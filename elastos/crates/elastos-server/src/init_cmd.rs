use std::path::{Path, PathBuf};

pub fn run_capsule_init(name: String, dir: Option<PathBuf>, with_part: bool) -> anyhow::Result<()> {
    let parent = dir.as_deref().unwrap_or_else(|| Path::new("."));
    if with_part {
        elastos_server::init::init_bus2_capsule_with_part_in(parent, &name)
    } else {
        elastos_server::init::init_bus2_capsule_in(parent, &name)
    }
}

pub fn run_capsule_renew(dir: PathBuf) -> anyhow::Result<()> {
    match elastos_server::app_library::renew(&dir)? {
        Some(version) => println!("Renewed the app library, which was from {version}."),
        None => println!("The app library is already the one of this elastos."),
    }
    Ok(())
}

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
    use std::time::Duration;

    const CHILD: &str = "ELASTOS_TEST_CAPSULE_INIT_CHILD";

    fn names_its_interfaces(manifest: &serde_json::Value) {
        for id in ["elastos:core@0.1", "elastos:ui@0.2"] {
            let digest = elastos_common::wit_interface_sha256(id).unwrap();
            assert_eq!(manifest["wit_interfaces"][id], digest);
        }
    }

    // One child owns the working directory. Keep optional compiler probes
    // off PATH and reap the child before the temporary directory is removed.
    async fn run_init_child(dir: &Path, test: &str) -> Result<String, &'static str> {
        let log = dir.join("stdout");
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([test, "--exact", "--nocapture"])
            .env(CHILD, "1")
            .env("PATH", dir)
            .current_dir(dir)
            .stdout(std::fs::File::create(&log).unwrap())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().unwrap();
        let Ok(status) = tokio::time::timeout(Duration::from_secs(30), child.wait()).await else {
            #[cfg(unix)]
            {
                use nix::sys::signal::{killpg, Signal};
                let group = nix::unistd::Pid::from_raw(child.id().unwrap() as i32);
                let _ = killpg(group, Signal::SIGKILL);
            }
            let _ = child.start_kill();
            child.wait().await.unwrap();
            return Err("capsule init child exceeded 30 seconds");
        };
        let stdout = std::fs::read_to_string(log).unwrap();
        assert!(status.unwrap().success(), "{stdout}");
        Ok(stdout)
    }

    #[tokio::test(start_paused = true)]
    async fn capsule_init_child_timeout() {
        if std::env::var_os(CHILD).is_some() {
            std::thread::sleep(Duration::from_secs(31));
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let result =
            run_init_child(temp.path(), "init_cmd::tests::capsule_init_child_timeout").await;
        assert_eq!(
            result.unwrap_err(),
            "capsule init child exceeded 30 seconds"
        );
    }

    #[tokio::test]
    async fn capsule_init_cli_parses_and_scaffolds_bus2_project() {
        use clap::Parser;

        let cli = crate::Cli::try_parse_from(["elastos", "capsule", "init", "hello"]);
        assert!(cli.is_ok(), "{}", cli.err().unwrap());
        let launch = crate::Cli::try_parse_from(["elastos", "capsule", "my-app"]).unwrap();
        assert!(matches!(
            launch.command,
            Some(crate::Commands::Capsule { command: None, name: Some(name), .. })
                if name == "my-app"
        ));

        if std::env::var_os(CHILD).is_some() {
            // Keep the three large CLI futures off the test thread's stack.
            let run = |cli| Box::pin(crate::run_cli(cli));
            run(cli.unwrap()).await.unwrap();
            let custom = || {
                crate::Cli::try_parse_from([
                    "elastos",
                    "capsule",
                    "init",
                    "hello",
                    "--dir",
                    "Sam's apps",
                ])
                .unwrap()
            };
            run(custom()).await.unwrap();
            let error = run(custom()).await.unwrap_err();
            assert_eq!(error.to_string(), "Directory 'hello' already exists");
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let stdout = run_init_child(
            temp.path(),
            "init_cmd::tests::capsule_init_cli_parses_and_scaffolds_bus2_project",
        )
        .await
        .unwrap();
        assert!(stdout.lines().any(|line| line == "  cd hello"), "{stdout}");
        let hint = format!(r"  cd -- 'Sam'\''s apps{}hello'", std::path::MAIN_SEPARATOR);
        assert!(stdout.lines().any(|line| line == hint), "{stdout}");
        for project in ["hello", "Sam's apps/hello"] {
            let dir = temp.path().join(project);
            let manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.join("capsule.json")).unwrap()).unwrap();
            assert_eq!(manifest["name"], "hello");
            names_its_interfaces(&manifest);
            assert!(dir.join("Cargo.lock").is_file());
            assert!(dir.join("wit/core-0.1/package.wit").is_file());
            assert!(dir.join("src/lib.rs").is_file());
        }
    }

    /// A person who types `elastos init` gets the project that Home accepts.
    #[tokio::test]
    async fn plain_init_makes_the_project_of_capsule_init() {
        use clap::Parser;

        if std::env::var_os(CHILD).is_some() {
            for args in [
                &["elastos", "init", "hello"][..],
                &["elastos", "capsule", "init", "hello", "--dir", "other"],
            ] {
                let cli = crate::Cli::try_parse_from(args).unwrap();
                Box::pin(crate::run_cli(cli)).await.unwrap();
            }
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let test = "init_cmd::tests::plain_init_makes_the_project_of_capsule_init";
        let stdout = run_init_child(temp.path(), test).await.unwrap();
        let read = |path: String| std::fs::read_to_string(temp.path().join(path)).unwrap();
        for file in [
            "capsule.json",
            "Cargo.toml",
            "Cargo.lock",
            "src/lib.rs",
            "lib/VERSION",
        ] {
            let plain = read(format!("hello/{file}"));
            assert_eq!(plain, read(format!("other/hello/{file}")), "{file}");
        }
        let manifest = serde_json::from_str(&read("hello/capsule.json".into())).unwrap();
        names_its_interfaces(&manifest);
        assert!(manifest.get("bus_contract").is_none(), "{manifest}");
        for step in ["build", "sign", "dev"] {
            let step = format!("  elastos capsule {step}");
            // Both print the steps, for the first time and after a change.
            let printed = stdout.lines().filter(|line| *line == step).count();
            assert!(printed >= 2 && printed % 2 == 0, "{step}: {stdout}");
        }
    }

    #[tokio::test]
    async fn capsule_init_rejects_invalid_name_before_creating_parent() {
        use clap::Parser;

        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("new");
        for name in ["../escape", &"a".repeat(65)] {
            let cli = crate::Cli::try_parse_from([
                "elastos",
                "capsule",
                "init",
                name,
                "--dir",
                parent.to_str().unwrap(),
            ])
            .unwrap();
            assert_eq!(
                crate::run_cli(cli).await.unwrap_err().to_string(),
                "Capsule name must be 1-64 lowercase letters, numbers, or hyphens, without a leading or trailing hyphen"
            );
        }
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }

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
            names_its_interfaces(&manifest);
            assert!(std::path::Path::new("hello/wit/core-0.1/package.wit").is_file());
            let guest = std::fs::read_to_string("hello/src/lib.rs").unwrap();
            assert!(guest.contains("export_app!"));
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
