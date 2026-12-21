use super::managed::{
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
