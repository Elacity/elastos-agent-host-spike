use elastos_server::managed::{
    CheckLocalhost, LocalhostChecking, LocalhostProfile, Peer, Role, StartupRequest, StartupResult,
};
use std::num::NonZeroU64;

fn peers() -> (Peer, Peer) {
    let runtime = Peer {
        install: NonZeroU64::new(7).unwrap(),
        generation: NonZeroU64::new(2).unwrap(),
        role: Role::Runtime,
    };
    (
        runtime,
        Peer {
            role: Role::Home,
            ..runtime
        },
    )
}

#[test]
#[cfg(unix)]
fn startup_binds_both_messages_to_the_handoff() {
    let (runtime, home) = peers();
    let root = tempfile::tempdir().unwrap();
    let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
    let result = |runtime| StartupResult::Identity {
        runtime,
        did: did.clone(),
    };
    Peer::check_pair(runtime, home).unwrap();
    StartupRequest::Identity { home }.verify(home).unwrap();
    assert_eq!(result(runtime).public_did(runtime).unwrap(), did);
    for other in [
        Peer {
            install: NonZeroU64::MIN,
            ..home
        },
        Peer {
            generation: NonZeroU64::MIN,
            ..home
        },
    ] {
        assert!(Peer::check_pair(runtime, other).is_err());
        assert!(StartupRequest::Identity { home: other }
            .verify(home)
            .is_err());
        assert!(result(Peer {
            role: Role::Runtime,
            ..other
        })
        .public_did(runtime)
        .is_err());
    }
    assert!(Peer::check_pair(home, runtime).is_err());
    assert!(StartupRequest::Identity { home: runtime }
        .verify(runtime)
        .is_err());
    assert!(result(home).public_did(home).is_err());
}

#[test]
fn startup_accepts_only_the_public_identity_operation() {
    let (runtime, home) = peers();
    for message in [
        serde_json::json!({"Identity":{"home": home, "path": "elsewhere"}}),
        serde_json::json!({"Other":{"home": home}}),
    ] {
        assert!(serde_json::from_value::<StartupRequest>(message).is_err());
    }
    let malformed = StartupResult::Identity {
        runtime,
        did: "invalid".into(),
    };
    assert!(malformed.public_did(runtime).is_err());
    let extra = serde_json::json!({"Identity":{"runtime":runtime,"did":"invalid","extra":1}});
    assert!(serde_json::from_value::<StartupResult>(extra).is_err());
}

const DID: &str = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";

#[test]
fn localhost_messages_reject_unknown_fields() {
    let (runtime, home) = peers();
    let mut request = serde_json::json!({"home": home, "profile": "CheckedHelper"});
    let mut reply = serde_json::json!({"runtime": runtime, "did": DID, "helper_cid": null});
    let check: CheckLocalhost = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(check.home, home);
    assert_eq!(check.profile, LocalhostProfile::CheckedHelper);
    let result: LocalhostChecking = serde_json::from_value(reply.clone()).unwrap();
    result.verify(runtime, LocalhostProfile::NoHelper).unwrap();

    request["path"] = "elsewhere".into();
    reply["path"] = "elsewhere".into();
    assert_eq!(
        serde_json::from_value::<CheckLocalhost>(request)
            .err()
            .unwrap()
            .to_string(),
        "unknown field `path`, expected `home` or `profile`"
    );
    assert_eq!(
        serde_json::from_value::<LocalhostChecking>(reply)
            .err()
            .unwrap()
            .to_string(),
        "unknown field `path`, expected one of `runtime`, `did`, `helper_cid`"
    );
}

#[test]
fn localhost_checking_binds_runtime_identity() {
    let (runtime, home) = peers();
    let verify = |peer, expected, did: &str| {
        LocalhostChecking {
            runtime: peer,
            did: did.into(),
            helper_cid: None,
        }
        .verify(expected, LocalhostProfile::NoHelper)
    };
    for (peer, expected) in [
        (home, home),
        (home, runtime),
        (
            Peer {
                install: NonZeroU64::MIN,
                ..runtime
            },
            runtime,
        ),
        (
            Peer {
                generation: NonZeroU64::MIN,
                ..runtime
            },
            runtime,
        ),
    ] {
        assert_eq!(
            verify(peer, expected, DID).err().unwrap().to_string(),
            "wrong identity result"
        );
    }
    assert_eq!(
        verify(runtime, runtime, "invalid")
            .err()
            .unwrap()
            .to_string(),
        "DID must be one canonical Ed25519 did:key"
    );
}

#[test]
fn localhost_checking_requires_canonical_helper_selection() {
    use LocalhostProfile::{CheckedHelper, NoHelper};
    let (runtime, _) = peers();
    let verify = |profile, helper_cid| {
        LocalhostChecking {
            runtime,
            did: DID.into(),
            helper_cid,
        }
        .verify(runtime, profile)
    };
    let hex = "0123456789abcdef".repeat(4);
    let cid = format!("sha256:{hex}");
    for (profile, expected) in [(NoHelper, None), (CheckedHelper, Some(cid.clone()))] {
        let (identity, selected) = verify(profile, expected.clone()).unwrap();
        assert_eq!(identity.did(), DID);
        assert_eq!(selected, expected);
    }
    for (profile, selection) in [
        (NoHelper, Some(cid.clone())),
        (CheckedHelper, None),
        (CheckedHelper, Some(hex.clone())),
        (CheckedHelper, Some(format!("SHA256:{hex}"))),
        (CheckedHelper, Some(format!("sha512:{hex}"))),
        (CheckedHelper, Some(cid[..cid.len() - 1].into())),
        (CheckedHelper, Some(format!("{cid}0"))),
        (CheckedHelper, Some(cid.replace('f', "g"))),
        (CheckedHelper, Some(cid.replace('b', "B"))),
        (
            CheckedHelper,
            Some(format!("sha256:{}", hex.to_uppercase())),
        ),
    ] {
        let Err(error) = verify(profile, selection.clone()) else {
            panic!("{profile:?} accepted {selection:?}");
        };
        assert_eq!(error.to_string(), "wrong localhost selection");
    }
}

#[test]
fn chain_call_covers_provider_protocol() {
    use elastos_server::managed::ChainCall;
    use serde_json::{json, to_value};

    // Generate full and required-only frames from the provider's tagged enum.
    // Fail on unfamiliar syntax or field types instead of skipping new calls.
    let source = include_str!("../../../../capsules/chain-provider/src/protocol.rs");
    use quote::ToTokens;
    use syn::{punctuated::Punctuated, Item, Meta, Token};
    let file = syn::parse_file(source).expect("parse chain-provider protocol.rs");
    let request_enum = file
        .items
        .iter()
        .find_map(|item| match item {
            Item::Enum(item) if item.ident == "Request" => Some(item),
            _ => None,
        })
        .expect("chain-provider Request enum");
    let mut lifecycle = Vec::new();
    for variant in &request_enum.variants {
        let name = variant.ident.to_string();
        let name = name.as_str();
        let mut op = String::new();
        for c in name.chars() {
            if c.is_ascii_uppercase() && !op.is_empty() {
                op.push('_');
            }
            op.push(c.to_ascii_lowercase());
        }
        let mut request = json!({"op":op});
        let mut minimal = request.clone();
        let mut protocol_defaults = serde_json::Map::new();
        for field in &variant.fields {
            let key = field
                .ident
                .as_ref()
                .unwrap_or_else(|| panic!("{name} needs named fields"))
                .to_string();
            let key = key.as_str();
            let default_fn = field.attrs.iter().find_map(|attr| {
                if !attr.path().is_ident("serde") {
                    return None;
                }
                attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                    .ok()?
                    .into_iter()
                    .find_map(|meta| match meta {
                        Meta::Path(path) if path.is_ident("default") => Some(None),
                        Meta::NameValue(nv) if nv.path.is_ident("default") => match nv.value {
                            syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Str(lit),
                                ..
                            }) => Some(Some(lit.value())),
                            _ => None,
                        },
                        _ => None,
                    })
            });
            let ty = field.ty.to_token_stream().to_string().replace(' ', "");
            request[key] = match ty.as_str() {
                "String" | "Option<String>" => json!("sample"),
                "Value" => json!({}),
                "Vec<String>" => json!(["channel"]),
                "Vec<f64>" => json!([12.5]),
                "u16" | "Option<u16>" => json!(2),
                "ProtectedContentPolicyAction" => json!("stream"),
                "Option<ProtectedContentExpectedItem>" => {
                    json!({"channel":"a","token_id":"1","creator":"b"})
                }
                "Vec<ProtectedContentRoyaltyShare>" => json!([{"address":"a","units":2}]),
                "ProtectedContentAccessBlock" => json!("finalized"),
                "ChainProofKind" | "NodeLifecycleAction" => json!("status"),
                _ => panic!("add a {ty} sample for {name}"),
            };
            match &default_fn {
                None => minimal[key] = request[key].clone(),
                Some(None) if ty.starts_with("Option<") => {}
                Some(None) if ty.starts_with("Vec<") => {
                    protocol_defaults.insert(key.to_owned(), json!([]));
                }
                Some(None) if ty == "ProtectedContentAccessBlock" => {
                    // Protocol enum default is Latest.
                    protocol_defaults.insert(key.to_owned(), json!("latest"));
                }
                Some(Some(path)) => {
                    let value = named_protocol_default(&file, path)
                        .unwrap_or_else(|| panic!("{name}.{key}: unknown default {path}"));
                    protocol_defaults.insert(key.to_owned(), value);
                }
                Some(None) if matches!(name, "Init" | "Shutdown") => {}
                Some(None) => panic!("add a bare default for {name}.{key}: {ty}"),
            }
        }
        let call = serde_json::from_value::<ChainCall>(request.clone());
        if matches!(name, "Init" | "Shutdown") {
            assert!(call.is_err());
            assert!(serde_json::from_value::<ChainCall>(minimal).is_err());
            lifecycle.push(name.to_owned());
        } else {
            let call = call.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(to_value(call).unwrap(), request);
            let call = serde_json::from_value::<ChainCall>(minimal.clone())
                .unwrap_or_else(|e| panic!("minimal {name}: {e}"));
            // Absent options stay absent. Concrete defaults come from
            // protocol.rs so a provider default change fails this mirror.
            for (key, value) in protocol_defaults {
                minimal[key] = value;
            }
            assert_eq!(to_value(call).unwrap(), minimal, "minimal {name}");
        }
    }
    assert_eq!(lifecycle, ["Init", "Shutdown"]);
}

fn named_protocol_default(file: &syn::File, path: &str) -> Option<serde_json::Value> {
    use quote::ToTokens;
    use syn::Item;
    let name = path.rsplit("::").next().unwrap_or(path);
    for item in &file.items {
        let Item::Fn(func) = item else { continue };
        if func.sig.ident != name {
            continue;
        }
        let syn::ReturnType::Type(_, ty) = &func.sig.output else {
            continue;
        };
        let [syn::Stmt::Expr(body, _)] = func.block.stmts.as_slice() else {
            continue;
        };
        // `const fn name() -> T { LIT }` or `{ CONST_NAME }`.
        let ty = ty.to_token_stream().to_string().replace(' ', "");
        match (ty.as_str(), body) {
            (
                "u16" | "u64",
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(v),
                    ..
                }),
            ) => {
                return Some(serde_json::json!(v.base10_parse::<u64>().ok()?));
            }
            ("u16" | "u64", syn::Expr::Path(path)) => {
                let ident = path.path.get_ident()?.to_string();
                for item in &file.items {
                    let Item::Const(item) = item else { continue };
                    if item.ident != ident {
                        continue;
                    }
                    let syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Int(v),
                        ..
                    }) = &*item.expr
                    else {
                        continue;
                    };
                    return Some(serde_json::json!(v.base10_parse::<u64>().ok()?));
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(unix)]
pub(crate) mod registration {
    use super::peers;
    use crate::managed::credentials::{self, Client};
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
    use elastos_identity::webauthn::RegistrationCandidate;
    use elastos_identity::{IdentityManager, RegistrationResponse};
    use sha2::{Digest, Sha256};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tracing_subscriber::prelude::*;

    const RP: &str = "home.example";
    const ORIGIN: &str = "https://home.example";
    const CHILD: &str = "ELASTOS_TEST_REGISTRATION_ROLE";

    #[derive(Clone, Default)]
    struct Parses(Arc<AtomicUsize>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Parses {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if event.metadata().target() == "elastos_identity::registration_key" {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn response(challenge: &str, valid: bool) -> RegistrationResponse {
        let mut response = crate::auth::owner_attestation_for_test(challenge, RP, ORIGIN);
        if !valid {
            // Preserve the complete attestation up to the P-256 point.
            let object = &mut response.response.attestation_object;
            let mut bytes = B64.decode(&*object).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            *object = B64.encode(bytes);
        }
        response
    }

    pub(crate) struct FixtureScope<'a> {
        pub(crate) ceremony: &'a str,
        pub(crate) rp_id: &'a str,
        pub(crate) origin: &'a str,
        challenge: &'a str,
    }

    fn scope<'a, S: From<FixtureScope<'a>>>(ceremony: &'a str, challenge: &'a str) -> S {
        FixtureScope {
            ceremony,
            rp_id: RP,
            origin: ORIGIN,
            challenge,
        }
        .into()
    }

    // On S16, method lookup reaches this trait. On S17, Client's inherent
    // methods take precedence and Runtime keeps the challenge. Explicit
    // trait calls exercise the local control on both revisions.
    trait LocalRegistration {
        async fn registration_challenge(&self, scope: FixtureScope<'_>) -> anyhow::Result<String> {
            assert!(!scope.ceremony.is_empty());
            Ok(B64.encode(rand::random::<[u8; 32]>()))
        }

        async fn verify_registration(
            &self,
            scope: FixtureScope<'_>,
            reply: RegistrationResponse,
        ) -> anyhow::Result<serde_json::Value> {
            IdentityManager::verify_registration_candidate(
                &reply,
                scope.rp_id,
                scope.origin,
                scope.challenge,
            )
            .map(public_facts)
        }
    }

    impl LocalRegistration for Client {}

    fn public_facts(candidate: RegistrationCandidate) -> serde_json::Value {
        let key = candidate.credential;
        serde_json::json!({
            "credential_id": key.credential_id,
            "rp_id": key.rp_id,
            "origin": candidate.origin,
            "user_verified": candidate.user_verified,
            "sign_count": key.sign_count,
            "key_digest": Sha256::digest(key.public_key.as_bytes()).to_vec(),
        })
    }

    async fn challenge(client: &Client, ceremony: &str) -> String {
        let scope = scope(ceremony, "");
        client.registration_challenge(scope).await.unwrap()
    }

    async fn verify(
        client: &Client,
        ceremony: &str,
        challenge: &str,
        reply: RegistrationResponse,
    ) -> anyhow::Result<serde_json::Value> {
        let scope = scope(ceremony, challenge);
        Ok(serde_json::to_value(
            client.verify_registration(scope, reply).await?,
        )?)
    }

    async fn home_check(client: Client, parses: Parses) {
        assert!(!client.registered().await.unwrap());
        let first = challenge(&client, "control").await;
        let control = LocalRegistration::registration_challenge(&client, scope("legacy", ""))
            .await
            .unwrap();
        assert_ne!(first, control);
        let local = |valid| {
            LocalRegistration::verify_registration(
                &client,
                scope("control", &first),
                response(&first, valid),
            )
        };
        let expected = local(true).await.unwrap();
        assert!(local(false)
            .await
            .unwrap_err()
            .to_string()
            .contains("Invalid EC public key"));
        let baseline = parses.0.load(Ordering::SeqCst);
        assert_eq!(baseline, 2, "legacy control");

        let actual = verify(&client, "control", &first, response(&first, true))
            .await
            .unwrap();
        assert_eq!(actual, expected);
        let second = challenge(&client, "invalid").await;
        assert_ne!(first, second);
        assert_eq!(B64.decode(&second).unwrap().len(), 32);
        assert!(
            verify(&client, "invalid", &second, response(&second, false))
                .await
                .is_err()
        );
        assert!(!client.registered().await.unwrap());
        assert_eq!(
            parses.0.load(Ordering::SeqCst) - baseline,
            0,
            "Home COSE verifier calls"
        );
    }

    #[tokio::test]
    async fn registration_rs256_and_verification_flags() {
        let root = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
        let (runtime, home) = peers();
        let (server, channel) = UnixStream::pair().unwrap();
        let client = Client::connect(runtime, home, channel).unwrap();
        let worker = std::thread::spawn(move || {
            credentials::serve(root.path(), &did, runtime, home, server).unwrap();
            assert!(!root.path().join("identity/credentials.json").exists());
        });

        for flags in [0x41, 0x44, 0x45] {
            let challenge = challenge(&client, "rsa").await;
            let mut reply = response(&challenge, true);
            // A legal clientDataJSON near its limit makes this request larger
            // than the 4 KiB frames used for status, lists and removals.
            let json = &mut reply.response.client_data_json;
            let mut bytes = B64.decode(&*json).unwrap();
            bytes.resize(3072, b' ');
            *json = B64.encode(bytes);
            let mut data = Sha256::digest(RP.as_bytes()).to_vec();
            data.push(flags);
            data.extend_from_slice(&[0; 20]);
            let id = B64.decode(&reply._raw_id).unwrap();
            data.extend_from_slice(&(id.len() as u16).to_be_bytes());
            data.extend(id);
            // RSA, RS256, 2048-bit modulus from the identity verification vector, e=65537.
            data.extend(
                hex::decode(concat!(
                    "a401030339010020590100",
                    "b46062899be0b9f25018e81494c3889573c1acdd27db80f03609ebd92f",
                    "95419036edc31052283ae0367602e40e710621b02e4dbf1d44954966eb86",
                    "208c114f2cd885629cbe2a89598469e12ded100969065156e2de32ea3f72",
                    "041c6e36a8e7b9b77d58ec7ff7ad5d4e9dff37d3c0ef976ab358ee64f1b3",
                    "1af35d65a01362bc64c8b6aec7e4959f192c3263a38f4f6c012797d6041f",
                    "870ffed7ab8a4653b89d75b3997a7cb13cc08775ba779652c9c4316cb03a",
                    "797244d257b4571b8bf928eb6d735b15f7a8d20239867844891664500a2c",
                    "0d8b416c402d931f2664701a8d024a7f9d2911283f1ee487e8e43798a394",
                    "dc2165e448003c8fb61aad773e109ceed3",
                    "2143010001"
                ))
                .unwrap(),
            );
            let mut attestation = hex::decode("a168617574684461746159").unwrap();
            attestation.extend_from_slice(&(data.len() as u16).to_be_bytes());
            attestation.extend(data);
            reply.response.attestation_object = B64.encode(attestation);
            let local =
                IdentityManager::verify_registration_candidate(&reply, RP, ORIGIN, &challenge);
            let actual = verify(&client, "rsa", &challenge, reply).await;
            if flags == 0x45 {
                let verified = actual.unwrap();
                assert_eq!(verified["credential_id"], B64.encode(b"synthetic-owner"));
                assert_eq!(verified["origin"], ORIGIN);
                assert_eq!(verified["rp_id"], RP);
                assert_eq!(verified["user_verified"], true);
                assert_eq!(verified, public_facts(local.unwrap()));
            } else {
                assert!(local.unwrap_err().to_string().contains("flag not set"));
                assert!(actual.is_err());
            }
        }
        drop(client);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn registration_verify_owner() {
        let (runtime, home) = peers();
        if let Ok(role) = std::env::var(CHILD) {
            // Observe all threads, including the blocking client, in each isolated process.
            let parses = Parses::default();
            tracing::subscriber::set_global_default(
                tracing_subscriber::registry().with(parses.clone()),
            )
            .unwrap();
            let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
            if role == "home" {
                home_check(Client::connect(runtime, home, stream).unwrap(), parses).await;
            } else {
                assert_eq!(role, "runtime");
                let path = std::path::Path::new(".");
                let (_, did) = elastos_identity::load_existing_did(path).unwrap();
                credentials::serve(path, &did, runtime, home, stream).unwrap();
                assert_eq!(
                    parses.0.load(Ordering::SeqCst),
                    2,
                    "Runtime COSE verifier calls"
                );
            }
            return;
        }

        run_pair("registration_verify_owner");
    }

    struct Guided([u8; 32]);

    // S17 resolves these calls to the public bound path. On S18 the inherent
    // methods in the enrollment fixture take precedence. The control calls
    // the legacy implementation explicitly on both revisions.
    trait LegacyBound {
        fn begin(&self, root: &std::path::Path) -> (IdentityManager, String);
        fn submit(
            &self,
            manager: &mut IdentityManager,
            reply: &RegistrationResponse,
        ) -> anyhow::Result<RegistrationCandidate>;
    }

    impl LegacyBound for Guided {
        fn begin(&self, root: &std::path::Path) -> (IdentityManager, String) {
            let mut manager = IdentityManager::new(root.into()).unwrap();
            let challenge = manager
                .begin_bound_principal_registration("guided", RP, ORIGIN, self.0)
                .unwrap()
                .public_key
                .challenge;
            (manager, challenge)
        }

        fn submit(
            &self,
            manager: &mut IdentityManager,
            reply: &RegistrationResponse,
        ) -> anyhow::Result<RegistrationCandidate> {
            manager.verify_bound_registration("guided", reply, RP, ORIGIN, self.0)
        }
    }

    #[test]
    fn guided_candidate_is_one_use() {
        let root = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(root.path()).unwrap();
        let guided = Guided([7; 32]);
        let (mut runtime, challenge) = guided.begin(root.path());
        let reply = response(&challenge, true);
        let _first = guided.submit(&mut runtime, &reply).unwrap();
        let second = guided.submit(&mut runtime, &reply);
        assert!(!root.path().join("identity/credentials.json").exists());
        assert_eq!(
            1 + usize::from(second.is_ok()),
            1,
            "verified candidates before admission"
        );
        assert!(second.is_err());
    }

    #[test]
    fn legacy_bound_verification_stays_under_auth_control() {
        let root = tempfile::tempdir().unwrap();
        let guided = Guided([7; 32]);
        let (mut manager, challenge) = LegacyBound::begin(&guided, root.path());
        let reply = response(&challenge, true);
        for _ in 0..2 {
            let candidate = LegacyBound::submit(&guided, &mut manager, &reply).unwrap();
            assert_eq!(
                candidate.credential.credential_id,
                B64.encode(b"synthetic-owner")
            );
        }
        assert!(manager.cancel_challenge("guided"));
        assert!(!root.path().join("identity/credentials.json").exists());
    }

    fn run_pair(test: &str) {
        let root = tempfile::tempdir().unwrap();
        let private = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(root.path()).unwrap();
        let (server, browser) = UnixStream::pair().unwrap();
        let spawn = |role: &str, dir: &std::path::Path, socket: UnixStream| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!("managed_tests::registration::{test}"),
                    "--nocapture",
                ])
                .current_dir(dir)
                .env(CHILD, role)
                .stdin(OwnedFd::from(socket))
                .spawn()
                .unwrap()
        };
        let mut worker = spawn("runtime", root.path(), server);
        let mut browser = spawn("home", private.path(), browser);
        assert_ne!(worker.id(), browser.id());
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while browser.try_wait().unwrap().is_none() || worker.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                for child in [&mut browser, &mut worker] {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                panic!("registration fixture timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!root.path().join("identity/credentials.json").exists());
        assert!(!private.path().join("identity").exists());
        assert!(
            browser.wait().unwrap().success(),
            "Home registration check failed"
        );
        assert!(
            worker.wait().unwrap().success(),
            "Runtime registration check failed"
        );
    }

    mod enrollment {
        use super::*;
        use crate::managed::enrollment::{Enrollment, Enrollments, Handle, Purpose, Verified};
        use elastos_identity::store::IdentityStore;
        use elastos_identity::webauthn::managed::ManagedCredentials;
        use elastos_identity::StoredCredential;

        impl Guided {
            fn request(&self) -> Enrollment {
                Enrollment {
                    binding: self.0,
                    ..enrollment(Purpose::FirstOwner)
                }
            }

            pub(super) fn begin(&self, root: &std::path::Path) -> (Enrollments, String) {
                let (_, did) = elastos_identity::load_existing_did(root).unwrap();
                let mut runtime = Enrollments::open(root, &did).unwrap();
                let challenge = runtime.begin(&self.request()).unwrap();
                (runtime, challenge)
            }

            pub(super) fn submit(
                &self,
                runtime: &mut Enrollments,
                reply: &RegistrationResponse,
            ) -> anyhow::Result<Handle> {
                runtime.verify(self.request(), reply)
            }
        }

        #[tokio::test]
        async fn guided_candidate_channel_returns_only_one_handle() {
            let Ok(role) = std::env::var(CHILD) else {
                return run_pair("enrollment::guided_candidate_channel_returns_only_one_handle");
            };
            let stream = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
            let (runtime, home) = peers();
            if role == "runtime" {
                let root = std::path::Path::new(".");
                let (_, did) = elastos_identity::load_existing_did(root).unwrap();
                credentials::serve(root, &did, runtime, home, stream).unwrap();
                assert!(!root.join("identity/credentials.json").exists());
                return;
            }
            assert_eq!(role, "home");
            let client = Client::connect(runtime, home, stream).unwrap();
            assert!(!client.registered().await.unwrap());
            let request = enrollment(Purpose::FirstOwner);
            let challenge = client.begin_enrollment(request.clone()).await.unwrap();
            let bytes = serde_json::to_vec(&response(&challenge, true)).unwrap();
            let submit = || {
                client.finish_enrollment(request.clone(), serde_json::from_slice(&bytes).unwrap())
            };
            let first = submit().await.unwrap();
            assert_eq!(
                serde_json::to_value(first)
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .len(),
                32
            );
            let second = submit().await;
            assert!(!client.registered().await.unwrap());
            assert_eq!(
                1 + usize::from(second.is_ok()),
                1,
                "verified candidates before admission"
            );
            assert!(second.is_err());
        }

        fn enrollment(purpose: Purpose) -> Enrollment {
            Enrollment {
                scope: scope("guided", ""),
                purpose,
                binding: [7; 32],
            }
        }

        struct Fixture {
            root: tempfile::TempDir,
            did: String,
        }

        impl Fixture {
            fn new() -> Self {
                let root = tempfile::tempdir().unwrap();
                let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
                Self { root, did }
            }

            fn open(&self) -> Enrollments {
                Enrollments::open(self.root.path(), &self.did).unwrap()
            }

            fn credentials(&self) -> Vec<StoredCredential> {
                ManagedCredentials::open(self.root.path(), &self.did)
                    .unwrap()
                    .credentials()
                    .unwrap()
            }

            fn admit(&self, request: &Enrollment, id: &[u8]) -> (Verified, [u8; 32]) {
                let mut runtime = self.open();
                let before = self.credentials();
                let (handle, digest) = verify_once(&mut runtime, request, id);
                let path = self.root.path().join("verified.json");
                let key = runtime
                    .admit(handle, request, digest, |record| {
                        assert_eq!(self.credentials(), before, "credential written before save");
                        assert_eq!(record.candidate().credential.credential_id, B64.encode(id));
                        std::fs::write(&path, serde_json::to_vec(record)?)?;
                        Ok(())
                    })
                    .unwrap();
                assert!(runtime
                    .admit(handle, request, digest, |_| panic!("handle reused"))
                    .is_err());
                let saved: Verified =
                    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(key, saved.candidate().credential);
                let mut expected = before;
                expected.push(key);
                assert_eq!(self.credentials(), expected);
                (saved, digest)
            }
        }

        fn verify_once(
            runtime: &mut Enrollments,
            request: &Enrollment,
            id: &[u8],
        ) -> (Handle, [u8; 32]) {
            let challenge = runtime.begin(request).unwrap();
            let reply =
                crate::auth::passkey_attestation_with_id_for_test(&challenge, RP, ORIGIN, id);
            let handle = runtime.verify(request.clone(), &reply).unwrap();
            assert!(runtime.verify(request.clone(), &reply).is_err());
            (
                handle,
                Sha256::digest(serde_json::to_vec(&reply).unwrap()).into(),
            )
        }

        fn check_addition(purpose: Purpose, changed: Purpose, require_new: bool) {
            let fixture = Fixture::new();
            fixture.admit(&enrollment(Purpose::FirstOwner), b"owner");
            let request = enrollment(purpose);
            let (saved, digest) = fixture.admit(&request, b"additional");
            let committed = fixture.credentials();
            let mut runtime = fixture.open();
            assert!(runtime.resume(&saved, &request, None).is_err());
            assert!(runtime.resume(&saved, &request, Some([0; 32])).is_err());
            assert!(runtime
                .resume(&saved, &enrollment(changed), Some(digest))
                .is_err());
            assert_eq!(
                runtime.resume(&saved, &request, Some(digest)).unwrap(),
                saved.candidate().credential
            );

            // A fresh ceremony for the same key distinguishes new principals
            // from reconciliation of an added or recovered credential.
            let challenge = runtime.begin(&request).unwrap();
            let reply = crate::auth::passkey_attestation_with_id_for_test(
                &challenge,
                RP,
                ORIGIN,
                b"additional",
            );
            let result = runtime.verify(request.clone(), &reply);
            if require_new {
                assert!(
                    matches!(result, Err(error) if error.to_string() == "credential already registered")
                );
            } else {
                let digest = Sha256::digest(serde_json::to_vec(&reply).unwrap()).into();
                let key = runtime
                    .admit(result.unwrap(), &request, digest, |_| Ok(()))
                    .unwrap();
                assert_eq!(key, saved.candidate().credential);
            }
            assert_eq!(fixture.credentials(), committed);

            // A saved addition cannot restore a credential after removal.
            let key = &saved.candidate().credential;
            ManagedCredentials::open(fixture.root.path(), &fixture.did)
                .unwrap()
                .remove_revoked(&key.credential_id, &key.rp_id, &key.public_key)
                .unwrap();
            assert!(runtime.resume(&saved, &request, Some(digest)).is_err());
            assert_eq!(fixture.credentials(), committed[..1]);
        }

        #[test]
        fn ordinary_registration_requires_a_new_key() {
            check_addition(Purpose::Ordinary, Purpose::Guest, true);
        }

        #[test]
        fn guest_registration_requires_a_new_key() {
            check_addition(Purpose::Guest, Purpose::Ordinary, true);
        }

        #[test]
        fn added_key_reconciles_only_for_the_bound_session() {
            let add_key = |session: &str| Purpose::AddKey {
                principal: "owner".into(),
                session: session.into(),
                proof: "proof".into(),
            };
            check_addition(add_key("current"), add_key("other"), false);
        }

        #[test]
        fn recovery_reconciles_only_for_the_saved_intent() {
            check_addition(Purpose::Recovery, Purpose::Guest, false);
        }

        #[test]
        fn first_owner_resumes_only_the_exact_saved_credential() {
            let fixture = Fixture::new();
            let request = enrollment(Purpose::FirstOwner);
            let mut runtime = fixture.open();
            let (handle, digest) = verify_once(&mut runtime, &request, b"owner");
            let file = fixture.root.path().join("identity/credentials.json");
            let error = runtime
                .admit(handle, &request, digest, |_| {
                    assert!(!file.exists());
                    anyhow::bail!("save failed")
                })
                .unwrap_err();
            assert_eq!(error.to_string(), "save failed");
            assert!(runtime
                .admit(handle, &request, digest, |_| panic!("failed handle reused"))
                .is_err());
            assert!(!file.exists());
            drop(runtime);

            let (saved, digest) = fixture.admit(&request, b"owner");
            let mut runtime = fixture.open();
            let mut changed = request.clone();
            changed.binding[0] ^= 1;
            assert!(runtime.resume(&saved, &changed, None).is_err());
            assert!(runtime.resume(&saved, &request, Some([0; 32])).is_err());

            let mut store = IdentityStore::new(fixture.root.path()).unwrap();
            store.load().unwrap();
            let mut owner = saved.candidate().credential.clone();
            owner.sign_count += 1;
            store.update_sign_count(&owner.credential_id, owner.sign_count);
            store.save().unwrap();
            let committed = std::fs::read(&file).unwrap();
            for response in [None, Some(digest)] {
                assert_eq!(runtime.resume(&saved, &request, response).unwrap(), owner);
                assert_eq!(std::fs::read(&file).unwrap(), committed);
            }
            assert_eq!(fixture.credentials(), [owner.clone()]);

            assert!(store.remove_credential(&owner.credential_id));
            owner.public_key.push('x');
            store.add_credential(owner.clone());
            store.save().unwrap();
            assert!(runtime.resume(&saved, &request, None).is_err());
            assert_eq!(fixture.credentials(), [owner]);
        }
    }
}
