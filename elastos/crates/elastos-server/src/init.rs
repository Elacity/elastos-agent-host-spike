//! Capsule scaffolding commands (`elastos init` and `elastos capsule init`).

use std::path::Path;

const BUS_V2_WIT: &str = include_str!("../../../wit-bus-v2/elastos-bus-v2.wit");

const BUS_V2_LOCK_TEMPLATE: &str =
    include_str!("../../../tests/fixtures/components/bus-v2/Cargo.lock");

const BUS_WIT: &str = include_str!("../../../wit/elastos-bus-v1.wit");

fn validate_capsule_name(name: &str) -> anyhow::Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !valid {
        anyhow::bail!(
            "Capsule name must be 1-64 lowercase letters, numbers, or hyphens, without a leading or trailing hyphen"
        );
    }
    Ok(())
}

fn component_manifest(name: &str) -> serde_json::Value {
    serde_json::json!({
        "schema": elastos_common::SCHEMA_V1,
        "name": name,
        "version": "0.1.0",
        "description": format!("Run the {} app", name),
        "author": "local-development",
        "role": "app",
        "type": "wasm",
        "runtime_abi": "elastos.component/v1",
        "bus_contract": elastos_common::ELASTOS_BUS_V1_CONTRACT,
        "wit_world_sha256": elastos_common::elastos_bus_v1_wit_sha256(),
        "execution": "component",
        "projections": ["facts"],
        "entrypoint": format!("{}.component.wasm", name),
        "resources": {
            "memory_mb": 16,
            "gpu": false
        }
    })
}

fn content_manifest(name: &str) -> serde_json::Value {
    serde_json::json!({
        "schema": elastos_common::SCHEMA_V1,
        "name": name,
        "version": "0.1.0",
        "description": format!("{} documents", name),
        "author": "local-development",
        "role": "content",
        "type": "data",
        "entrypoint": "README.md",
        "viewer": "documents"
    })
}

/// Scaffold a WASM Component that uses the ElastOS Bus.
pub fn init_capsule(name: &str) -> anyhow::Result<()> {
    init_component_capsule(name, false)
}

/// Scaffold a draft Bus v2 Component.
pub fn init_bus2_capsule(name: &str) -> anyhow::Result<()> {
    init_component_capsule(name, true)
}

/// Create a Bus v2 project under the selected parent directory.
pub fn init_bus2_capsule_in(parent: &Path, name: &str) -> anyhow::Result<()> {
    init_component_capsule_in(parent, name, true)
}

fn init_component_capsule(name: &str, bus2: bool) -> anyhow::Result<()> {
    init_component_capsule_in(Path::new("."), name, bus2)
}

fn init_component_capsule_in(parent: &Path, name: &str, bus2: bool) -> anyhow::Result<()> {
    validate_capsule_name(name)?;
    if !bus2 {
        // Refuse before any project files exist. The stdout notice below is
        // only the pre-date sentence. Admission owns the once-per-process warning.
        elastos_common::validate_bus_v1_sunset_for_today().map_err(anyhow::Error::msg)?;
    }
    let dir = parent.join(name);
    if dir.exists() {
        anyhow::bail!("Directory '{}' already exists", name);
    }

    write_component_capsule(&dir, name, bus2)?;

    let core_artifact = name.replace('-', "_");
    if !bus2 {
        println!("{}", elastos_common::bus_v1_deprecation_notice());
    }
    if bus2 {
        println!("Bus v2 is a draft; a hash change needs a rebuild and reinstall");
        let sysroot = std::process::Command::new("rustc")
            .args(["--print", "sysroot"])
            .env("RUSTUP_AUTO_INSTALL", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok());
        let rustup_present = std::process::Command::new("rustup")
            .arg("--version")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success());
        if let Some(line) = wasm_target_hint(sysroot.as_deref(), rustup_present) {
            println!("{line}");
        }
        println!("The first Cargo build fetches crates unless they are cached locally.");
    }
    println!("Created capsule '{}'", name);
    println!();
    if parent == Path::new(".") {
        println!("  cd {name}");
    } else {
        let path = crate::install_transaction::shell_quote(&dir.to_string_lossy());
        println!("  cd -- {path}");
    }
    if bus2 {
        println!("{}", bus2_launch_instructions());
    } else {
        println!("  cargo build --release --target wasm32-unknown-unknown");
        println!(
            "  cargo run --quiet --manifest-path ../elastos/tools/componentize/Cargo.toml -- target/wasm32-unknown-unknown/release/{}.wasm {}.component.wasm",
            core_artifact, name
        );
        println!("  elastos run .");
    }
    println!();

    Ok(())
}

fn bus2_build_instructions() -> String {
    // `capsule sign` and `capsule dev` join this line once those subcommands exist.
    "  elastos capsule build".to_string()
}

pub(crate) fn bus2_launch_instructions() -> String {
    let build = bus2_build_instructions();
    let body = serde_json::json!({ "cid": "<staged-cid>" });
    format!(
        "{build}\n\
         Sign the built capsule, then approve its publisher in Home with your owner passkey.\n\
           cd dist/bundle\n\
           elastos sign-bundle . --out ../capsule.sig.json\n\
         Set HOME_URL to the bare Home origin, for example http://localhost:61883 (without /home/).\n\
         Open $HOME_URL/home/ and sign in as owner with your passkey.\n\
         Use the signer's DID and a random 43-128 character URL-safe [A-Za-z0-9_-] requester secret:\n\
           curl --fail-with-body \"$HOME_URL/api/home/publisher-trust/request\" -H \"Origin: $HOME_URL\" \\\n\
             -H 'Content-Type: application/json' --data '{{\"did\":\"<signer-did>\",\"app_name\":\"<app-name>\",\"requester_secret\":\"<requester-secret>\"}}'\n\
         Approve the request in Home with your passkey after comparing the DID and fingerprint.\n\
           elastos stage-bundle . --signature ../capsule.sig.json\n\
         Set HOME_OWNER_TOKEN to the Home-page token bound to your human admin passkey\n\
         (copy x-elastos-home-token from a signed-in Home browser request, not --cli-launch-token).\n\
         Replace <staged-cid> with the CID printed by stage-bundle.\n\
           curl --fail-with-body -X POST \"$HOME_URL/api/apps/home/launch/resident\" \\\n\
             -H \"x-elastos-home-token: $HOME_OWNER_TOKEN\" \\\n\
             -H \"Referer: $HOME_URL/home/\" -H 'Sec-Fetch-Site: same-origin' \\\n\
             -H \"Origin: $HOME_URL\" -H 'Content-Type: application/json' \\\n\
             --data-raw '{body}'\n\
         Replace <id> with the launch response's id. Read its frame through HTTP:\n\
           curl --fail-with-body \"$HOME_URL/api/apps/home/frame?app=<id>\" \\\n\
             -H \"x-elastos-home-token: $HOME_OWNER_TOKEN\" -H \"Origin: $HOME_URL\"\n\
         Publisher revocation applies to future launches; the running resident continues."
    )
}

fn wasm_target_hint(sysroot: Option<&str>, rustup_present: bool) -> Option<&'static str> {
    let present = sysroot
        .map(str::trim)
        .filter(|root| !root.is_empty())
        .map(Path::new)
        .is_some_and(|root| root.join("lib/rustlib/wasm32-unknown-unknown").is_dir());
    (rustup_present && !present).then_some("rustup target add wasm32-unknown-unknown")
}

fn bus2_lock_text(name: &str) -> anyhow::Result<String> {
    let template = BUS_V2_LOCK_TEMPLATE;
    let root = "\nname = \"elastos-bus-v2-conformance\"\n";
    if template.matches(root).count() != 1 {
        anyhow::bail!("Bus v2 Cargo.lock template must contain the conformance package name once");
    }
    let pinned = format!("\nname = \"{name}\"\n");
    // Reserve the template root, the guest's bindings and any package
    // with the generated app's exact name and version.
    let mut lock = template.replace(root, &pinned);
    for entry in template.split(&pinned).skip(1) {
        let version = entry
            .strip_prefix("version = \"")
            .and_then(|s| s.split_once('"'))
            .map(|(v, _)| v)
            .ok_or_else(|| anyhow::anyhow!("Missing Bus v2 Cargo.lock version"))?;
        if name == "wit-bindgen" || version == "0.1.0" {
            anyhow::bail!(
                "Capsule name '{name}' conflicts with a reserved Bus v2 Cargo.lock entry"
            );
        }
        // Cargo --locked requires qualified references once a name has
        // multiple versions. Already qualified references stay intact.
        lock = lock.replace(&format!(" \"{name}\","), &format!(" \"{name} {version}\","));
    }
    Ok(lock)
}

fn write_component_capsule(dir: &Path, name: &str, bus2: bool) -> anyhow::Result<()> {
    let bus2_lock = if bus2 {
        Some(bus2_lock_text(name)?)
    } else {
        None
    };
    std::fs::create_dir_all(dir.join("src"))?;
    std::fs::create_dir_all(dir.join("wit"))?;

    let mut capsule_json = component_manifest(name);
    if bus2 {
        capsule_json["bus_contract"] = elastos_common::ELASTOS_BUS_V2_CONTRACT.into();
        capsule_json["wit_world_sha256"] = elastos_common::elastos_bus_v2_wit_sha256().into();
    }
    std::fs::write(
        dir.join("capsule.json"),
        serde_json::to_string_pretty(&capsule_json)? + "\n",
    )?;
    let (wit_file, wit) = if bus2 {
        ("wit/elastos-bus-v2.wit", BUS_V2_WIT)
    } else {
        ("wit/elastos-bus-v1.wit", BUS_WIT)
    };
    std::fs::write(dir.join(wit_file), wit)?;

    let bindings = if bus2 {
        r#"{ version = "=0.60.0", default-features = false, features = ["macros", "async", "realloc"] }"#
    } else {
        r#""0.57.1""#
    };
    let mut cargo_toml = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2021"

[workspace]

[lib]
crate-type = ["cdylib"]

[dependencies]
wit-bindgen = {bindings}

[profile.release]
opt-level = "s"
lto = true
"#
    );
    if bus2 {
        cargo_toml.push_str("codegen-units = 1\npanic = \"abort\"\nstrip = true\n");
    }
    std::fs::write(dir.join("Cargo.toml"), cargo_toml)?;

    if let Some(lock) = bus2_lock {
        std::fs::write(dir.join("Cargo.lock"), lock)?;
    }

    let lib_rs = r#"wit_bindgen::generate!({
    path: "wit",
    world: "product-capsule-v1",
});

struct Capsule;

impl exports::elastos::bus::lifecycle::Guest for Capsule {
    fn run() -> Result<(), elastos::bus::types::BusError> {
        let _runtime = elastos::bus::runtime::info();
        let _identity = elastos::bus::identity::context();
        Ok(())
    }
}

export!(Capsule);
"#;
    let lib_rs = if bus2 {
        r##"wit_bindgen::generate!({
    path: "wit",
    world: "$BUS_V2_WORLD",
});

use elastos::bus::types::{BusError, Event};
use elastos::bus::ui::{Block, Button, Span};

struct Capsule;

fn plain_note(text: &str) -> String {
    text.chars()
        .filter(|ch| (*ch as u32) >= 0x20 || *ch == '\n' || *ch == '\t')
        .collect()
}

fn frame(count: u32, note: &str) -> Vec<Block> {
    vec![
        Block::Heading((1, vec![Span::Plain("Starter".to_string())])),
        Block::Paragraph(vec![
            Span::Plain(format!("Presses: {count}. Note: ")),
            Span::Plain(note.to_string()),
        ]),
        Block::Button(Button {
            action: "increment".to_string(),
            label: vec![Span::Plain("Add one".to_string())],
            grant: None,
        }),
        Block::Composer(Button {
            action: "note".to_string(),
            label: vec![Span::Plain("Write a note".to_string())],
            grant: None,
        }),
    ]
}

impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        let mut count = 0_u32;
        let mut note = String::new();
        elastos::bus::ui::present(frame(count, &note)).await?;
        while let Some(event) = events.next().await {
            match event {
                Event::Pressed(action) if action == "increment" => {
                    count = count.saturating_add(1);
                    elastos::bus::ui::present(frame(count, &note)).await?;
                }
                Event::TextSubmitted((action, text)) if action == "note" => {
                    note = plain_note(&text);
                    elastos::bus::ui::present(frame(count, &note)).await?;
                }
                Event::StopRequested | Event::GrantRevoked(_) => break,
                _ => {}
            }
        }
        Ok(())
    }
}

export!(Capsule);
"##
        .replace("$BUS_V2_WORLD", elastos_common::ELASTOS_BUS_V2_WORLD)
    } else {
        lib_rs.to_string()
    };
    std::fs::write(dir.join("src/lib.rs"), lib_rs)?;

    Ok(())
}

/// Scaffold a content capsule containing Markdown documents.
pub fn init_content_capsule(name: &str) -> anyhow::Result<()> {
    init_content_capsule_in(Path::new("."), name)
}

/// Scaffold content in an explicit parent directory.
pub fn init_content_capsule_in(parent: &Path, name: &str) -> anyhow::Result<()> {
    validate_capsule_name(name)?;
    let dir = parent.join(name);
    if dir.exists() {
        anyhow::bail!("Directory '{}' already exists", name);
    }

    std::fs::create_dir_all(&dir)?;
    let capsule_json = content_manifest(name);
    std::fs::write(
        dir.join("capsule.json"),
        serde_json::to_string_pretty(&capsule_json)? + "\n",
    )?;

    let readme = format!(
        "# {}\n\nWelcome to your ElastOS content capsule.\n\n\
         Add `.md` files to this directory, then share:\n\n\
         ```bash\n\
         elastos share {}\n\
         ```\n",
        name, name
    );
    std::fs::write(dir.join("README.md"), readme)?;

    println!("Created content capsule '{}'", name);
    println!();
    println!("  cd {}", name);
    println!("  # Add .md files, then:");
    println!("  elastos share .");
    println!();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    // Use the bounded entry point for fixtures, as the other bundle tests do.
    // The production walk census counts the server's walks separately.
    use elastos_bundle_identity::checked_bundle_within as walk;
    use elastos_common::CapsuleManifest;

    #[test]
    fn generated_component_manifest_is_current_and_has_no_ambient_authority() {
        let value = component_manifest("sample-app");
        let manifest: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        elastos_common::with_utc_ymd_override("2027-03-30", || manifest.validate().unwrap());
        assert_eq!(
            value["wit_world_sha256"],
            elastos_common::elastos_bus_v1_wit_sha256()
        );
        assert!(value.get("permissions").is_none());
        assert!(value.get("capabilities").is_none());
        assert!(value.get("authority").is_none());
        assert!(value.get("interfaces").is_none());
    }

    #[test]
    fn generated_component_project_is_self_contained() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sample-app");
        write_component_capsule(&dir, "sample-app", false).unwrap();

        assert!(dir.join("src/lib.rs").is_file());
        assert!(dir.join("wit/elastos-bus-v1.wit").is_file());
        assert!(!dir.join(".cargo/config.toml").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("wit/elastos-bus-v1.wit")).unwrap(),
            BUS_WIT
        );
        let manifest: CapsuleManifest =
            serde_json::from_str(&std::fs::read_to_string(dir.join("capsule.json")).unwrap())
                .unwrap();
        elastos_common::with_utc_ymd_override("2027-03-30", || manifest.validate().unwrap());
    }

    #[test]
    fn bus2_scaffold_embeds_exact_wit_and_admission_pin() {
        use sha2::{Digest, Sha256};
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "hello", true).unwrap();
        let wit = std::fs::read(temp.path().join("wit/elastos-bus-v2.wit")).unwrap();
        assert_eq!(
            wit,
            include_bytes!("../../../wit-bus-v2/elastos-bus-v2.wit")
        );
        assert!(!temp.path().join("wit/elastos-bus-v1.wit").exists());
        let mut manifest: CapsuleManifest =
            serde_json::from_slice(&std::fs::read(temp.path().join("capsule.json")).unwrap())
                .unwrap();
        assert_eq!(
            manifest.bus_contract.as_deref(),
            Some(elastos_common::ELASTOS_BUS_V2_CONTRACT)
        );
        assert_eq!(
            manifest.wit_world_sha256,
            Some(elastos_common::elastos_bus_v2_wit_sha256())
        );
        assert_eq!(
            manifest.wit_world_sha256,
            Some(format!("{:x}", Sha256::digest(&wit)))
        );
        manifest.validate().unwrap();
        // Only manifest admission is exercised here; this fixture has no signing key.
        std::fs::write(
            temp.path().join("hello.component.wasm"),
            b"\0asm\x0d\0\x01\0",
        )
        .unwrap();
        let bundle = walk(temp.path(), crate::bundle_admission::BUNDLE_WALK_BUDGET).unwrap();
        crate::bundle_admission::admit_bundle_manifest(&bundle).unwrap();
        // Admission validates the same manifest before accepting the contract name.
        let mut changed = wit;
        changed[0] ^= 1;
        manifest.wit_world_sha256 = Some(format!("{:x}", Sha256::digest(changed)));
        let refusal = manifest.validate().unwrap_err();
        assert!(refusal.contains("wit_world_sha256"), "{refusal}");
        assert!(
            refusal.contains(&elastos_common::elastos_bus_v2_wit_sha256()),
            "{refusal}"
        );
        assert!(refusal.contains("product-capsule-v2"), "{refusal}");
    }

    #[test]
    fn v1_scaffold_keeps_its_original_guest_and_cargo_bytes() {
        use sha2::{Digest, Sha256};
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "sample-app", false).unwrap();
        for (path, expected) in [
            (
                "Cargo.toml",
                "86a9f1749e10d604969f02bb37a8ca2a272920e32df8c31f5ff79d6ceb55a166",
            ),
            (
                "src/lib.rs",
                "0f857ff9607883bda2bb453f066d2ef42ec8325872ac21652b5c6d088cb6f037",
            ),
        ] {
            assert_eq!(
                format!(
                    "{:x}",
                    Sha256::digest(std::fs::read(temp.path().join(path)).unwrap())
                ),
                expected,
                "{path}"
            );
        }
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(temp.path().join("capsule.json")).unwrap())
                .unwrap();
        assert_eq!(value, component_manifest("sample-app"));
        assert!(!temp.path().join("wit/elastos-bus-v2.wit").exists());
    }

    #[test]
    fn printed_bus2_launch_body_matches_runtime_request() {
        let instructions = bus2_launch_instructions();
        assert!(instructions.starts_with("  elastos capsule build\nSign the built capsule"));
        assert!(instructions
            .contains("\ncd dist/bundle\nelastos sign-bundle . --out ../capsule.sig.json\n"));
        assert!(instructions.contains("\nelastos stage-bundle . --signature ../capsule.sig.json\n"));
        assert!(!instructions.contains("capsule sign"), "{instructions}");
        assert!(!instructions.contains(" dev"), "{instructions}");
        assert!(
            !instructions.contains("ELASTOS_SOURCE")
                && !instructions.contains("RUNTIME_API_URL")
                && !instructions.contains("api/capsules"),
            "{instructions}"
        );
        for command in ["sign-bundle", "stage-bundle", "publisher-trust/request"] {
            assert!(instructions.contains(command));
        }
        assert!(instructions.contains("/api/apps/home/launch/resident"));
        assert!(instructions.contains("/api/apps/home/frame?app=<id>"));
        assert!(instructions.contains("owner passkey"));
        assert!(instructions.contains("bare Home origin"));
        assert!(instructions.contains("Open $HOME_URL/home/"));
        assert!(instructions.contains("Referer: $HOME_URL/home/"));
        assert!(instructions.contains("Sec-Fetch-Site: same-origin"));
        assert!(instructions.contains("human admin passkey"));
        assert!(instructions.contains("URL-safe [A-Za-z0-9_-]"));
        assert!(instructions.contains("copy x-elastos-home-token"));
        assert!(instructions.contains("signed-in Home browser request"));
        assert!(instructions.contains("not --cli-launch-token"));
        assert!(instructions.contains("x-elastos-home-token: $HOME_OWNER_TOKEN"));
        let body = instructions
            .lines()
            .find_map(|line| line.trim().strip_prefix("--data-raw '"))
            .unwrap()
            .strip_suffix('\'')
            .unwrap();
        assert_eq!(body, r#"{"cid":"<staged-cid>"}"#);
        serde_json::from_str::<crate::api::viewer_gateway::HomeLaunchContentRequest>(body).unwrap();
        serde_json::from_str::<crate::api::routes::ResidentLaunchRequest>(body).unwrap();
    }

    #[test]
    fn printed_bus2_instructions_name_only_the_implemented_build_command() {
        let instructions = bus2_build_instructions();
        assert_eq!(instructions, "  elastos capsule build");
        assert!(!instructions.contains("sign"), "{instructions}");
        assert!(!instructions.contains(" dev"), "{instructions}");
        assert!(
            !instructions.contains("ELASTOS_SOURCE")
                && !instructions.contains("RUNTIME_API_URL")
                && !instructions.contains("api/capsules"),
            "{instructions}"
        );
    }

    #[test]
    fn init_refuses_bus_v1_scaffold_on_and_after_removal_date() {
        let temp = tempfile::tempdir().unwrap();
        for (date, name) in [
            (elastos_common::BUS_V1_REMOVAL_DATE, "on-date"),
            ("2027-04-01", "after-date"),
        ] {
            let error = elastos_common::with_utc_ymd_override(date, || {
                init_component_capsule_in(temp.path(), name, false)
                    .unwrap_err()
                    .to_string()
            });
            assert!(error.contains("was removed"), "{date}: {error}");
            assert!(
                error.contains(elastos_common::BUS_V1_REMOVAL_DATE),
                "{error}"
            );
            assert!(
                error.contains(elastos_common::ELASTOS_BUS_V2_CONTRACT),
                "{error}"
            );
            assert!(
                !error.contains("will be removed"),
                "post-date init must not use the future-tense notice: {error}"
            );
            assert!(!temp.path().join(name).exists(), "{date} wrote a project");
        }
        let before = std::time::UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(1))
            .expect("one second before 1970-01-01");
        let clock_error = elastos_common::with_system_time_override(before, || {
            init_component_capsule_in(temp.path(), "bad-clock", false)
                .unwrap_err()
                .to_string()
        });
        assert!(clock_error.contains("1970-01-01"), "{clock_error}");
        assert!(clock_error.contains("refused"), "{clock_error}");
        assert!(!temp.path().join("bad-clock").exists());
        elastos_common::with_utc_ymd_override("2027-03-30", || {
            init_component_capsule_in(temp.path(), "before-date", false).unwrap();
        });
        assert!(temp.path().join("before-date/capsule.json").is_file());
        let before_manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(temp.path().join("before-date/capsule.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            before_manifest["bus_contract"],
            elastos_common::ELASTOS_BUS_V1_CONTRACT
        );
        elastos_common::with_utc_ymd_override(elastos_common::BUS_V1_REMOVAL_DATE, || {
            init_component_capsule_in(temp.path(), "bus2-on-date", true).unwrap();
        });
        let bus2_manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(temp.path().join("bus2-on-date/capsule.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            bus2_manifest["bus_contract"],
            elastos_common::ELASTOS_BUS_V2_CONTRACT
        );
    }

    #[test]
    fn missing_wasm_target_prints_exact_install_command() {
        let temp = tempfile::tempdir().unwrap();
        for sysroot in [None, Some(""), Some(" \n\t"), temp.path().to_str()] {
            assert_eq!(
                wasm_target_hint(sysroot, true),
                Some("rustup target add wasm32-unknown-unknown")
            );
        }
        for sysroot in [None, Some(""), temp.path().to_str()] {
            assert_eq!(wasm_target_hint(sysroot, false), None);
        }
        std::fs::create_dir_all(temp.path().join("lib/rustlib/wasm32-wasip1")).unwrap();
        assert_eq!(
            wasm_target_hint(temp.path().to_str(), true),
            Some("rustup target add wasm32-unknown-unknown")
        );
        std::fs::create_dir_all(temp.path().join("lib/rustlib/wasm32-unknown-unknown")).unwrap();
        assert_eq!(wasm_target_hint(temp.path().to_str(), true), None);
    }

    #[test]
    fn bus2_refuses_existing_directory_and_preserves_its_contents() {
        let temp = tempfile::tempdir().unwrap();
        let name = "existing-capsule";
        let dir = temp.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        let sentinel = dir.join("capsule.json");
        std::fs::write(&sentinel, b"keep these exact bytes\n").unwrap();
        let error = init_component_capsule_in(temp.path(), name, true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(
            std::fs::read(&sentinel).unwrap(),
            b"keep these exact bytes\n"
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn bus2_bindings_match_the_conformance_fixture() {
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "hello", true).unwrap();
        let generated: toml::Value =
            toml::from_str(&std::fs::read_to_string(temp.path().join("Cargo.toml")).unwrap())
                .unwrap();
        let release = &generated["profile"]["release"];
        assert_eq!(release["codegen-units"].as_integer(), Some(1));
        assert_eq!(release["panic"].as_str(), Some("abort"));
        assert_eq!(release["strip"].as_bool(), Some(true));
        let fixture: toml::Value = toml::from_str(include_str!(
            "../../../tests/fixtures/components/bus-v2/Cargo.toml"
        ))
        .unwrap();
        assert_eq!(
            generated["dependencies"]["wit-bindgen"],
            fixture["dependencies"]["wit-bindgen"]
        );
    }

    #[test]
    fn bus2_scaffold_writes_locked_cargo_lock_and_interactive_guest() {
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "hello", true).unwrap();
        let lock_path = temp.path().join("Cargo.lock");
        assert!(lock_path.is_file(), "Bus v2 scaffold must write Cargo.lock");
        let lock = std::fs::read_to_string(&lock_path).unwrap();
        assert!(lock.contains("name = \"hello\""), "{lock}");
        assert!(lock.contains("wit-bindgen"), "{lock}");
        assert!(!lock.contains("elastos-bus-v2-conformance"), "{lock}");
        let parsed: toml::Value = toml::from_str(&lock).expect("Cargo.lock parses");
        assert_eq!(parsed["version"].as_integer(), Some(4));
        let packages = parsed["package"].as_array().expect("packages");
        let names: Vec<&str> = packages
            .iter()
            .map(|package| package["name"].as_str().expect("package name"))
            .collect();
        assert!(!names.contains(&"elastos-bus-v2-conformance"), "{names:?}");
        assert_eq!(names.iter().filter(|name| **name == "hello").count(), 1);
        assert!(names.contains(&"wit-bindgen"), "{names:?}");
        let hello = packages
            .iter()
            .find(|package| package["name"].as_str() == Some("hello"))
            .expect("hello package");
        assert!(hello.get("source").is_none(), "{hello}");
        assert_eq!(
            hello["dependencies"].as_array().map(|deps| deps.len()),
            Some(1)
        );
        assert_eq!(hello["dependencies"][0].as_str(), Some("wit-bindgen"));
        let guest = std::fs::read_to_string(temp.path().join("src/lib.rs")).unwrap();
        assert!(guest.contains("Block::Button"), "{guest}");
        assert!(guest.contains("Block::Composer"), "{guest}");
        assert!(guest.contains("Event::Pressed"), "{guest}");
        assert!(guest.contains("Event::TextSubmitted"), "{guest}");
    }

    #[test]
    fn bus2_guest_keeps_a_long_note_in_its_own_span_and_drops_c0() {
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "hello", true).unwrap();
        let guest = std::fs::read_to_string(temp.path().join("src/lib.rs")).unwrap();
        assert!(
            guest.contains("Span::Plain(format!(\"Presses: {count}. Note: \"))"),
            "{guest}"
        );
        assert!(guest.contains("Span::Plain(note.to_string())"), "{guest}");
        assert!(guest.contains("note = plain_note(&text)"), "{guest}");
        assert!(
            guest.contains("(*ch as u32) >= 0x20 || *ch == '\\n' || *ch == '\\t'"),
            "{guest}"
        );
        assert!(!guest.contains("Presses: {count}. Note: {note}"), "{guest}");
    }

    #[test]
    fn auditmed_dependency_names_keep_their_pins() {
        for name in ["log", "bytes", "syn", "anyhow"] {
            let temp = tempfile::tempdir().unwrap();
            let result = init_bus2_capsule_in(temp.path(), name);
            assert!(result.is_ok(), "{name}: {result:?}");
            let lock = std::fs::read_to_string(temp.path().join(name).join("Cargo.lock")).unwrap();
            let mut expected: toml::Value = toml::from_str(BUS_V2_LOCK_TEMPLATE).unwrap();
            let packages = expected["package"].as_array_mut().unwrap();
            let version = packages
                .iter()
                .find(|p| p["name"].as_str() == Some(name))
                .map(|p| p["version"].as_str().unwrap().to_owned());
            for p in packages {
                if p.get("source").is_none() {
                    p["name"] = name.into();
                }
                if let Some(deps) = p.get_mut("dependencies") {
                    for dep in deps.as_array_mut().unwrap() {
                        if dep.as_str() == Some(name) {
                            *dep = format!("{name} {}", version.as_ref().unwrap()).into();
                        }
                    }
                }
            }
            assert_eq!(toml::from_str::<toml::Value>(&lock).unwrap(), expected);
        }
    }

    #[test]
    fn auditmed_bus2_refuses_collisions_before_writing() {
        for name in ["elastos-bus-v2-conformance", "leb128fmt", "wit-bindgen"] {
            let temp = tempfile::tempdir().unwrap();
            let error = init_component_capsule_in(temp.path(), name, true)
                .unwrap_err()
                .to_string();
            assert_eq!(
                error,
                format!("Capsule name '{name}' conflicts with a reserved Bus v2 Cargo.lock entry")
            );
            assert!(
                !temp.path().join(name).exists(),
                "{name} must not leave a project directory"
            );
        }
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "logbook", true).unwrap();
        let parsed: toml::Value =
            toml::from_str(&std::fs::read_to_string(temp.path().join("Cargo.lock")).unwrap())
                .unwrap();
        let names: Vec<&str> = parsed["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|package| package["name"].as_str())
            .collect();
        assert_eq!(names.iter().filter(|name| **name == "logbook").count(), 1);
        assert_eq!(names.iter().filter(|name| **name == "log").count(), 1);
    }

    struct Bus2StarterFrames {
        after_press: Vec<String>,
        after_long_note: Vec<String>,
        after_control_note: Vec<String>,
    }

    fn bus2_plain_spans(nodes: &[elastos_compute::providers::bus2_ui::Block]) -> Vec<String> {
        use elastos_compute::providers::bus2_ui::{Block, Span};
        let mut texts = Vec::new();
        for node in nodes {
            let spans = match node {
                Block::Heading { spans, .. }
                | Block::Paragraph { spans }
                | Block::Button { spans, .. }
                | Block::Composer { spans, .. } => spans,
                _ => continue,
            };
            for span in spans {
                if let Span::Plain(text) = span {
                    texts.push(text.clone());
                }
            }
        }
        texts
    }

    fn bus2_frame_has_starter_controls(
        nodes: &[elastos_compute::providers::bus2_ui::Block],
    ) -> bool {
        use elastos_compute::providers::bus2_ui::Block;
        nodes
            .iter()
            .any(|node| matches!(node, Block::Button { action, .. } if action == "increment"))
            && nodes
                .iter()
                .any(|node| matches!(node, Block::Composer { action, .. } if action == "note"))
    }

    async fn bus2_frame_when(
        provider: &elastos_compute::providers::ComponentProvider,
        resident: &elastos_compute::providers::ResidentActivation,
        app: &str,
        ready: impl Fn(&elastos_compute::providers::bus2_ui::Frame) -> bool,
    ) -> Result<elastos_compute::providers::bus2_ui::Frame, String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(frame) = provider.read_v2_frame(None, app).await {
                if ready(&frame) {
                    return Ok(frame);
                }
            }
            if let Some(outcome) = resident.outcome() {
                return Err(format!(
                    "resident ended before the starter frame updated: {outcome:?}"
                ));
            }
            if std::time::Instant::now() >= deadline {
                return Err("timed out waiting for the starter frame".to_string());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    async fn bus2_starter_answered(
        provider: &elastos_compute::providers::ComponentProvider,
        resident: &elastos_compute::providers::ResidentActivation,
        app: &str,
    ) -> Result<Bus2StarterFrames, String> {
        let first = bus2_frame_when(provider, resident, app, |frame| {
            bus2_frame_has_starter_controls(&frame.nodes)
                && bus2_plain_spans(&frame.nodes)
                    .iter()
                    .any(|text| text == "Presses: 0. Note: ")
        })
        .await?;
        provider
            .press_v2_frame(None, app, first.revision, "increment")
            .await
            .map_err(str::to_string)?;
        let pressed = bus2_frame_when(provider, resident, app, |frame| {
            frame.revision != first.revision
                && bus2_frame_has_starter_controls(&frame.nodes)
                && bus2_plain_spans(&frame.nodes)
                    .iter()
                    .any(|text| text == "Presses: 1. Note: ")
        })
        .await?;
        let long_note = "a".repeat(1000);
        provider
            .submit_v2_frame(None, app, pressed.revision, "note", &long_note)
            .await
            .map_err(str::to_string)?;
        let after_long = bus2_frame_when(provider, resident, app, |frame| {
            frame.revision != pressed.revision
                && bus2_frame_has_starter_controls(&frame.nodes)
                && bus2_plain_spans(&frame.nodes)
                    .iter()
                    .any(|text| text == &long_note)
        })
        .await?;
        provider
            .submit_v2_frame(None, app, after_long.revision, "note", "\u{1}kept\n\t")
            .await
            .map_err(str::to_string)?;
        let after_control = bus2_frame_when(provider, resident, app, |frame| {
            frame.revision != after_long.revision
                && bus2_frame_has_starter_controls(&frame.nodes)
                && bus2_plain_spans(&frame.nodes)
                    .iter()
                    .any(|text| text == "kept\n\t")
        })
        .await?;
        Ok(Bus2StarterFrames {
            after_press: bus2_plain_spans(&pressed.nodes),
            after_long_note: bus2_plain_spans(&after_long.nodes),
            after_control_note: bus2_plain_spans(&after_control.nodes),
        })
    }

    #[tokio::test]
    // CI lab-standin runs this exact row after fetching the fixture dependencies.
    #[ignore = "builds a component; run explicitly in CI lab-standin with cached crates and wasm32-unknown-unknown"]
    async fn bus2_generated_guest_builds_admits_and_presents() {
        use elastos_compute::providers::{ActivationOutcome, ComponentProvider};
        use elastos_compute::{ComputeProvider, ResidentLifecycle};
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let build = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "hello", true).unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        // Preserve all fetched dependency pins; only the local root package differs.
        let fixture_lock = include_str!("../../../tests/fixtures/components/bus-v2/Cargo.lock");
        let fixture_root = "\nname = \"elastos-bus-v2-conformance\"\n";
        assert_eq!(fixture_lock.matches(fixture_root).count(), 1);
        let guest_lock = fixture_lock.replace(fixture_root, "\nname = \"hello\"\n");
        let lock_path = temp.path().join("Cargo.lock");
        assert_eq!(
            std::fs::read_to_string(&lock_path).unwrap(),
            guest_lock,
            "the guest build must use the scaffolded Cargo.lock"
        );
        let metadata = std::process::Command::new("cargo")
            .args(["metadata", "--format-version", "1", "--locked", "--offline"])
            .env("RUSTUP_AUTO_INSTALL", "0")
            .current_dir(temp.path())
            .output()
            .unwrap();
        assert!(
            metadata.status.success(),
            "locked guest resolution failed: {}",
            String::from_utf8_lossy(&metadata.stderr)
        );
        let resolved: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
        let locked: toml::Value = toml::from_str(fixture_lock).unwrap();
        let pins = |packages: &[serde_json::Value]| {
            packages
                .iter()
                .filter(|p| p["source"].is_string())
                .map(|p| {
                    (
                        p["name"].as_str().unwrap().to_owned(),
                        p["version"].as_str().unwrap().to_owned(),
                        p["source"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<std::collections::BTreeSet<_>>()
        };
        let locked_packages = serde_json::to_value(&locked["package"]).unwrap();
        assert_eq!(
            pins(resolved["packages"].as_array().unwrap()),
            pins(locked_packages.as_array().unwrap()),
            "guest must use exactly the fetched fixture packages"
        );
        assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), guest_lock);
        // Exercise the production builder, including its explicit v2 contract
        // argument, path remaps, locked guest build, and component world check.
        let status = std::process::Command::new("bash")
            .arg(root.join("scripts/build-component-capsule.sh"))
            .arg(temp.path())
            .env("CARGO_NET_OFFLINE", "true")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("CARGO_TARGET_DIR", build.path().join("target"))
            .env("CARGO_BUILD_BUILD_DIR", build.path().join("build"))
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "generated Bus v2 guest failed to build and componentize"
        );
        assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), guest_lock);
        assert!(build
            .path()
            .join("target/wasm32-unknown-unknown/release/hello.wasm")
            .is_file());
        let bytes = std::fs::read(temp.path().join("hello.component.wasm")).unwrap();
        let bundle = walk(temp.path(), crate::bundle_admission::BUNDLE_WALK_BUDGET).unwrap();
        let admitted = crate::bundle_admission::admit_bundle_manifest(&bundle).unwrap();
        crate::component::validate_component_imports_for_contract(
            &bytes,
            elastos_common::ELASTOS_BUS_V2_CONTRACT,
        )
        .unwrap();
        let provider = ComponentProvider::new();
        let handle = provider
            .load_admitted(bytes, admitted.manifest)
            .await
            .unwrap();
        let mut resident = provider.start_resident(&handle).await.unwrap();
        let app = handle.id.as_str().to_string();
        let answered = tokio::time::timeout(
            Duration::from_secs(45),
            bus2_starter_answered(&provider, &resident, &app),
        )
        .await;
        // Stop the resident before assertions, including a failed presentation.
        provider.stop(&handle).await.unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(10), resident.ended())
            .await
            .expect("generated resident stops");
        let answered = answered
            .expect("starter interaction timed out")
            .expect("starter interaction");
        assert!(
            answered
                .after_press
                .iter()
                .any(|text| text == "Presses: 1. Note: "),
            "{:?}",
            answered.after_press
        );
        assert!(
            answered
                .after_long_note
                .iter()
                .any(|text| { text.len() == 1000 && text.bytes().all(|byte| byte == b'a') }),
            "{:?}",
            answered.after_long_note
        );
        assert!(
            answered
                .after_control_note
                .iter()
                .any(|text| text == "kept\n\t"),
            "{:?}",
            answered.after_control_note
        );
        assert!(
            answered
                .after_control_note
                .iter()
                .all(|text| !text.contains('\u{1}')),
            "{:?}",
            answered.after_control_note
        );
        assert!(
            answered
                .after_control_note
                .iter()
                .any(|text| text == "Presses: 1. Note: "),
            "{:?}",
            answered.after_control_note
        );
        assert!(
            matches!(
                outcome,
                ActivationOutcome::Returned | ActivationOutcome::Stopped
            ),
            "generated resident ends well: {outcome:?}"
        );
    }

    #[test]
    fn generated_content_manifest_points_to_the_created_document() {
        let value = content_manifest("sample-docs");
        let manifest: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        manifest.validate().unwrap();
        assert_eq!(value["entrypoint"], "README.md");
        assert_eq!(value["viewer"], "documents");
        assert_eq!(manifest.active_fields(), vec!["viewer"]);
    }

    #[test]
    fn capsule_names_cannot_escape_the_requested_directory() {
        for name in ["../escape", "Uppercase", "-leading", "trailing-", ""] {
            assert!(validate_capsule_name(name).is_err(), "accepted {name:?}");
        }
        validate_capsule_name("useful-app-2").unwrap();
    }
}
