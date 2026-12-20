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
    fn run_init_wasm_prints_bus_v1_removal_date_and_bus2_does_not() {
        const CHILD: &str = "ELASTOS_INIT_REMOVAL_NOTICE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let kind = std::env::var("ELASTOS_INIT_REMOVAL_NOTICE_KIND").unwrap();
            elastos_common::with_utc_ymd_override("2027-03-30", || {
                run_init("sample".into(), kind).unwrap();
            });
            return;
        }
        let notice = elastos_common::bus_v1_deprecation_notice();
        let date = elastos_common::BUS_V1_REMOVAL_DATE;
        let test = concat!(
            "init_cmd::tests::",
            "run_init_wasm_prints_bus_v1_removal_date_and_bus2_does_not"
        );
        for kind in ["wasm", "bus2"] {
            let temp = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([test, "--exact", "--nocapture"])
                .env(CHILD, "1")
                .env("ELASTOS_INIT_REMOVAL_NOTICE_KIND", kind)
                .env("RUSTUP_AUTO_INSTALL", "0")
                .current_dir(temp.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{kind}\n{stdout}\n{stderr}");
            if kind == "wasm" {
                assert!(stdout.lines().any(|line| line == notice), "{stdout}");
                assert!(stdout.contains(date), "{stdout}");
            } else {
                assert!(stdout.lines().all(|line| line != notice), "{stdout}");
                assert!(
                    !stdout.contains(date),
                    "bus2 scaffold printed {date}: {stdout}"
                );
            }
            assert!(temp.path().join("sample/capsule.json").is_file());
        }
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
