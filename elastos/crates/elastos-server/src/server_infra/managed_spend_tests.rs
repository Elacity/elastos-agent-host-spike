//! Use the real managed recheck with the library's per-Home agent fixture.
#[expect(
    dead_code,
    reason = "the identity check uses only the startup half of the channel"
)]
mod managed;

const LOCALHOST_UPDATE_TICK: std::time::Duration = std::time::Duration::from_secs(1);

mod managed_tests {
    use super::managed::{Endpoint, LocalRoots, ManagedStartup, VerifiedInstall};
    use crate::agents::{self, tests as fixture};
    use crate::managed::{Peer, Role, StartupRequest};
    use elastos_runtime::provider::ProviderRegistry;
    use std::fs;
    use std::io::Write;
    use std::num::NonZeroU64;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::Arc;

    pub(super) async fn restore_check() -> Option<Arc<ProviderRegistry>> {
        None
    }

    fn recheck(root: &Path) -> anyhow::Result<LocalRoots> {
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let home = Peer {
            install: NonZeroU64::MIN,
            generation: NonZeroU64::MIN,
            role: Role::Home,
        };
        let (stream, mut client) = UnixStream::pair().unwrap();
        let startup = ManagedStartup::admit(
            VerifiedInstall {
                id: home.install,
                root,
                did: &did,
            },
            home.generation,
            Role::Runtime,
            Endpoint { peer: home, stream },
        )
        .unwrap();
        client
            .write_all(&serde_json::to_vec(&StartupRequest::Identity { home }).unwrap())
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        let prepared = startup.prepare("fixture").unwrap();
        Ok(prepared.serve_identity()?.1)
    }

    #[test]
    fn spend_recovery_waits_for_ready_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let owner = "person:local:file-owner";
        crate::auth::store_test_human_principal(&root, owner);
        let agent = fixture::plant_for_dispatch(&root, owner, owner);
        let (_, floor) = {
            let _fault = fixture::stop_before_spend_file();
            agents::charge_model_spend(&root, owner, &agent, (0, 0), 40, 100, None).unwrap()
        };
        assert!(floor >= 40);
        assert_eq!(fixture::file_spent(&root, &agent), 0);
        crate::model_budget::take_spend_audit_loads();
        // With an existing Auth folder an early recovery would actually write.
        fs::write(root.join("Local"), b"busy").unwrap();
        assert!(recheck(&root).is_err());
        assert_eq!(fixture::file_spent(&root, &agent), 0);
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 0);
        fs::remove_file(root.join("Local")).unwrap();
        assert!(matches!(recheck(&root).unwrap(), LocalRoots::Ready(_)));
        assert_eq!(fixture::file_spent(&root, &agent), floor);
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 1);
    }

    #[test]
    fn deferred_roots_skip_spend_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fixture::allow_dispatch_spend(&root);
        elastos_identity::load_or_create_did(&root).unwrap();
        fs::write(
            root.join("identity/localhost-file-key-v1"),
            crate::localhost_file_migration::localhost_marker_record(&[7; 32]),
        )
        .unwrap();
        let lease = crate::update_controller::claim_file_move_for_update(&root).unwrap();
        // An early call can hit the host's second guard without opening Auth.
        let warnings = fixture::capture_warns(|| {
            assert!(matches!(recheck(&root).unwrap(), LocalRoots::Deferred));
        });
        assert!(!warnings.contains("agent spend heal skipped"), "{warnings}");
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 0);
        assert!(!root.join("ElastOS/System/Auth").try_exists().unwrap());

        // Prove the same Home can open the spend audit once the move is free.
        drop(lease);
        assert!(matches!(recheck(&root).unwrap(), LocalRoots::Ready(_)));
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 1);
    }
}
