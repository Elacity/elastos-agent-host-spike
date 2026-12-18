use elastos_server::managed::{Peer, Role, StartupRequest, StartupResult};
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
