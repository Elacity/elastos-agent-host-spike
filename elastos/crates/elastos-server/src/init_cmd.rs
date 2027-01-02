use std::path::{Path, PathBuf};

/// The language that a new app is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Language {
    Rust,
    #[value(help = say!("cli.a_first_version_switched_off_until_elastos"))]
    C,
    #[value(name = "javascript", alias = "js", hide = true)]
    JavaScript,
}

#[derive(clap::Args)]
pub struct ProjectOptions {
    #[arg(help = say!("cli.name_of_the_new_capsule_and_its_project"))]
    name: String,

    #[arg(help = say!("cli.parent_directory_for_the_project_defaults_to"))]
    #[arg(long)]
    dir: Option<PathBuf>,

    #[arg(help = say!("cli.start_with_an_app_that_runs_a_part_of_its_own"))]
    #[arg(long)]
    with_part: bool,

    #[arg(help = say!("cli.start_with_an_app_that_opens_only_for_a"))]
    #[arg(long, conflicts_with_all = ["with_part", "language"])]
    paid: bool,

    #[arg(help = say!("cli.language_of_the_app"))]
    #[arg(long, value_enum, default_value = "rust")]
    language: Language,
}

pub fn run_capsule_init(options: ProjectOptions) -> anyhow::Result<()> {
    let ProjectOptions {
        name,
        dir,
        with_part,
        paid,
        language,
    } = options;
    let parent = dir.as_deref().unwrap_or_else(|| Path::new("."));
    if paid {
        return elastos_server::init::init_paid_capsule_in(parent, &name);
    }
    match (language, with_part) {
        (Language::Rust, true) => {
            elastos_server::init::init_bus2_capsule_with_part_in(parent, &name)
        }
        (Language::Rust, false) => elastos_server::init::init_bus2_capsule_in(parent, &name),
        (Language::C, _) => {
            elastos_server::c_apps::ensure_on()?;
            elastos_server::init::init_c_capsule_in(parent, &name, with_part)
        }
        (Language::JavaScript, _) => {
            anyhow::bail!(say!("cli.an_app_in_javascript_brings_its_own_engine"))
        }
    }
}

pub fn run_capsule_renew(dir: PathBuf) -> anyhow::Result<()> {
    match elastos_server::app_library::renew(&dir)? {
        Some(version) => tell!(
            "cli.renewed_the_app_library_which_was_from",
            version = version
        ),
        None => tell!("cli.the_app_library_is_already_the_one_of_this"),
    }
    Ok(())
}

pub fn run_capsule_pass(home: &Path, dir: PathBuf) -> anyhow::Result<()> {
    let item = elastos_server::app_pass_sale::write_item_into_project(home, &dir)?;
    tell!(
        "cli.capsule_json_names_the_pass_of_this_app_item",
        item = item
    );
    tell!("cli.next_elastos_capsule_build_replace_elastos");
    Ok(())
}

pub fn run_init(name: String, capsule_type: String) -> anyhow::Result<()> {
    match capsule_type.as_str() {
        "wasm" => elastos_server::init::init_capsule(&name)?,
        "bus2" => elastos_server::init::init_bus2_capsule(&name)?,
        "content" => elastos_server::init::init_content_capsule(&name)?,
        _ => anyhow::bail!(
            say!("cli.unknown_capsule_type_capsule_type_supported"),
            capsule_type = capsule_type
        ),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_common::test_process::TestCommand as _;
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

    #[tokio::test]
    async fn paid_init_prints_only_the_steps_for_a_pass() {
        use clap::Parser;

        if std::env::var_os(CHILD).is_some() {
            let cli = crate::Cli::try_parse_from(["elastos", "capsule", "init", "notes", "--paid"])
                .unwrap();
            Box::pin(crate::run_cli(cli)).await.unwrap();
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let test = "init_cmd::tests::paid_init_prints_only_the_steps_for_a_pass";
        let stdout = run_init_child(temp.path(), test).await.unwrap();
        let commands: Vec<_> = stdout
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("cd ") || line.starts_with("elastos capsule "))
            .collect();
        assert_eq!(commands, ["cd notes", "elastos capsule pass"], "{stdout}");
    }

    /// Two Homes sell a pass under one app name. The item comes from the Home
    /// that the person named, and else from the usual one.
    #[cfg(unix)]
    #[tokio::test]
    async fn capsule_pass_reads_the_home_that_was_named() {
        use clap::Parser;

        if std::env::var_os(CHILD).is_some() {
            let here = std::env::current_dir().unwrap();
            let other = here.join("other/elastos");
            std::env::remove_var("ELASTOS_DATA_DIR");
            std::env::set_var("HOME", here.join("usual"));
            std::env::set_var("XDG_DATA_HOME", here.join("usual"));
            let usual = elastos_server::sources::default_data_dir();
            assert!(usual.starts_with(&here), "{}", usual.display());
            for (home, id) in [(&usual, "8"), (&other, "7")] {
                put_a_pass_on_sale(home, "hello", id);
            }
            let mut found = Vec::new();
            for (name, args, set) in [
                ("plain", vec![], false),
                ("named", vec!["--data-dir", "other/elastos"], false),
                ("set", vec![], true),
            ] {
                elastos_server::init::init_paid_capsule_in(Path::new(name), "hello").unwrap();
                let project = format!("{name}/hello");
                let words = [&["elastos", "capsule", "pass", &project][..], &args].concat();
                if set {
                    std::env::set_var("ELASTOS_DATA_DIR", &other);
                }
                let cli = crate::Cli::try_parse_from(words).unwrap();
                let done = Box::pin(crate::run_cli(cli)).await;
                let text = std::fs::read(Path::new(&project).join("capsule.json")).unwrap();
                let manifest: serde_json::Value = serde_json::from_slice(&text).unwrap();
                let item = manifest["access"]["item_id"].as_str().map(String::from);
                found.push((name, done.map_err(|why| why.to_string()), item));
            }
            let read = |name, id: &str| (name, Ok(()), Some(id.to_string()));
            assert_eq!(
                found,
                [read("plain", "8"), read("named", "7"), read("set", "7")]
            );
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let test = "init_cmd::tests::capsule_pass_reads_the_home_that_was_named";
        run_init_child(temp.path(), test).await.unwrap();
    }

    /// The record that Home keeps of a sale.
    #[cfg(unix)]
    fn put_a_pass_on_sale(home: &Path, app_name: &str, item_id: &str) {
        use sha2::Digest;
        let sale = serde_json::json!({
            "schema": "elastos.marketplace.app-pass-sale/v1",
            "app_name": app_name, "publisher_did": "did:key:p", "principal_id": "person:a",
            "account_id": "account", "address": "0x2", "attempt_id": "1",
            "content_access_id": "0x3",
            "terms": {"price": "0x5", "pay_token": "0x0", "copies": 3, "channel": "0x1"},
            "request": {
                "stage": "sale", "effect_id": "e", "approval_request_id": "a",
                "request_sha256": "s", "chain_namespace": "eip155:8453",
                "network": "base-mainnet", "to": "0x1", "value": "0x0", "data": "0x",
            },
            "progress": {"on_sale": {
                "transaction": "0xt",
                "item": {
                    "chain": "base-mainnet", "contract": format!("0x{}", "ab".repeat(20)),
                    "item_id": item_id,
                },
            }},
        });
        let folder = home.join("app-pass-sales");
        std::fs::create_dir_all(&folder).unwrap();
        let name = hex::encode(sha2::Sha256::digest(app_name.as_bytes()));
        std::fs::write(folder.join(format!("{name}.json")), sale.to_string()).unwrap();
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

    /// Nothing is written while the switch is off, or for a language without an engine.
    #[tokio::test]
    async fn a_language_that_is_off_or_missing_writes_nothing() {
        use clap::Parser;

        const OFF: &str = "ELASTOS_TEST_C_APPS_OFF_CHILD";
        let test = "init_cmd::tests::a_language_that_is_off_or_missing_writes_nothing";
        if std::env::var_os(OFF).is_none() {
            // A child gets an empty data folder of its own, where nothing is switched on.
            let temp = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([test, "--exact", "--nocapture"])
                .env(OFF, temp.path())
                .env("HOME", temp.path())
                .env("XDG_DATA_HOME", temp.path().join("data"))
                .test_output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            return;
        }
        let parent = PathBuf::from(std::env::var_os(OFF).unwrap()).join("new");
        for (language, said) in [
            ("c", "elastos config set c_apps true"),
            ("javascript", "brings its own engine"),
            ("js", "brings its own engine"),
        ] {
            let cli = crate::Cli::try_parse_from([
                "elastos",
                "capsule",
                "init",
                "hello",
                "--language",
                language,
                "--dir",
                parent.to_str().unwrap(),
            ])
            .unwrap();
            let error = Box::pin(crate::run_cli(cli)).await.unwrap_err().to_string();
            assert!(error.contains(said), "{language}: {error}");
            assert!(!parent.exists(), "{language}");
        }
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
            .test_output()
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
                .test_output()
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
