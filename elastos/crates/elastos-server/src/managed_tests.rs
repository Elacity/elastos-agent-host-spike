use super::managed::{Peer, Role, StartupRequest, StartupResult};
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
