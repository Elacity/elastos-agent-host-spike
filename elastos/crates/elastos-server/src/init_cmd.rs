pub fn run_init(name: String, capsule_type: String) -> anyhow::Result<()> {
    match capsule_type.as_str() {
        "wasm" => elastos_server::init::init_capsule(&name)?,
        "bus2" => elastos_server::init::init_bus2_capsule(&name)?,
        "content" => elastos_server::init::init_content_capsule(&name)?,
        _ => anyhow::bail!(
            "Unknown capsule type '{}'. Supported: wasm, bus2, content",
            capsule_type
        ),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_bus2_dispatch_writes_v2_project() {
        // A child test process gives run_init an isolated working directory.
        // Other tests keep their process-wide working directory unchanged.
        const CHILD: &str = "ELASTOS_INIT_BUS2_DISPATCH_CHILD";
        if std::env::var_os(CHILD).is_some() {
            run_init("hello".into(), "bus2".into()).unwrap();
            let manifest: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string("hello/capsule.json").unwrap())
                    .unwrap();
            assert_eq!(
                manifest["bus_contract"],
                elastos_common::ELASTOS_BUS_V2_CONTRACT
            );
            assert!(std::path::Path::new("hello/wit/elastos-bus-v2.wit").is_file());
            let guest = std::fs::read_to_string("hello/src/lib.rs").unwrap();
            assert!(guest.contains(elastos_common::ELASTOS_BUS_V2_WORLD));
            assert!(guest.contains("async fn run"));
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "init_cmd::tests::init_bus2_dispatch_writes_v2_project",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .current_dir(temp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(temp.path().join("hello/capsule.json").is_file());
    }

    #[test]
    fn init_bus2_dispatches_to_name_validation_before_writing() {
        for kind in ["bus2", "wasm"] {
            let error = run_init("../escape".into(), kind.into()).unwrap_err();
            assert!(
                error.to_string().starts_with("Capsule name must be"),
                "{kind}: {error}"
            );
        }
    }
}
