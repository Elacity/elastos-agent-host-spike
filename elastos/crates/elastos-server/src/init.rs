//! Capsule scaffolding commands (`elastos init`).

use std::path::{Path, PathBuf};

const BUS_V2_WIT: &str = include_str!("../../../wit-bus-v2/elastos-bus-v2.wit");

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
        "viewer": "documents",
        "interfaces": [{
            "id": format!("{}.content", name),
            "version": "1.0.0",
            "description": format!("{} documents", name),
            "methods": [{
                "id": "document.open",
                "description": "Open these documents",
                "risk": "launch",
                "approval": "runtime_policy",
                "audit": "event",
                "resource": "elastos://documents/document",
                "operation": "open",
                "output_schema": {
                    "schema": "elastos.documents.content-opened/v1",
                    "content_type": "text/markdown",
                    "viewer": "documents"
                }
            }]
        }]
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

fn init_component_capsule(name: &str, bus2: bool) -> anyhow::Result<()> {
    validate_capsule_name(name)?;
    let dir = PathBuf::from(name);
    if dir.exists() {
        anyhow::bail!("Directory '{}' already exists", name);
    }

    write_component_capsule(&dir, name, bus2)?;

    let core_artifact = name.replace('-', "_");
    if bus2 {
        println!("Bus v2 is a draft; a hash change needs a rebuild and reinstall");
        let targets = std::process::Command::new("rustup")
            .args(["target", "list", "--installed"])
            .output();
        let installed = targets.ok().filter(|output| output.status.success());
        if let Some(line) = wasm_target_hint(installed.as_ref().map(|o| o.stdout.as_slice())) {
            println!("{line}");
        }
        println!("The first Cargo build fetches crates unless they are cached locally.");
    }
    println!("Created capsule '{}'", name);
    println!();
    println!("  cd {}", name);
    println!("  cargo build --release --target wasm32-unknown-unknown");
    println!(
        "  cargo run --quiet --manifest-path ../elastos/tools/componentize/Cargo.toml -- target/wasm32-unknown-unknown/release/{}.wasm {}.component.wasm",
        core_artifact, name
    );
    println!("  elastos run .");
    println!();

    Ok(())
}

fn wasm_target_hint(installed: Option<&[u8]>) -> Option<&'static str> {
    let present = installed.is_some_and(|bytes| {
        String::from_utf8_lossy(bytes)
            .lines()
            .any(|line| line.trim() == "wasm32-unknown-unknown")
    });
    (!present).then_some("rustup target add wasm32-unknown-unknown")
}

fn write_component_capsule(dir: &Path, name: &str, bus2: bool) -> anyhow::Result<()> {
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
        r#"{ version = "=0.57.1", features = ["async"] }"#
    } else {
        r#""0.57.1""#
    };
    let cargo_toml = format!(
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
    std::fs::write(dir.join("Cargo.toml"), cargo_toml)?;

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
    world: "product-capsule-v2",
});

use elastos::bus::types::{BusError, Event};

struct Capsule;

impl exports::elastos::bus::lifecycle::Guest for Capsule {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        elastos::bus::ui::present(
            "application/vnd.elastos.ui+json;v=0".to_string(),
            br#"{"frame":[{"text":"Hello from Bus v2"}]}"#.to_vec(),
        ).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested | Event::GrantRevoked(_)) {
                break;
            }
        }
        Ok(())
    }
}

export!(Capsule);
"##
    } else {
        lib_rs
    };
    std::fs::write(dir.join("src/lib.rs"), lib_rs)?;

    Ok(())
}

/// Scaffold a content capsule containing Markdown documents.
pub fn init_content_capsule(name: &str) -> anyhow::Result<()> {
    validate_capsule_name(name)?;
    let dir = PathBuf::from(name);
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
    use elastos_common::CapsuleManifest;

    #[test]
    fn generated_component_manifest_is_current_and_has_no_ambient_authority() {
        let value = component_manifest("sample-app");
        let manifest: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        manifest.validate().unwrap();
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
        manifest.validate().unwrap();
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
        let bundle = elastos_bundle_identity::checked_bundle(temp.path()).unwrap();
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
    fn missing_wasm_target_prints_exact_install_command() {
        for installed in [
            None,
            Some(b"aarch64-apple-darwin\n".as_slice()),
            Some(b"wasm32-wasip1\n".as_slice()),
        ] {
            assert_eq!(
                wasm_target_hint(installed),
                Some("rustup target add wasm32-unknown-unknown")
            );
        }
        assert_eq!(
            wasm_target_hint(Some(b"aarch64-apple-darwin\nwasm32-unknown-unknown\n")),
            None
        );
    }

    #[test]
    #[ignore = "slow: compiles generated guest; needs cached crates and wasm32-unknown-unknown"]
    fn bus2_generated_guest_builds() {
        let temp = tempfile::tempdir().unwrap();
        write_component_capsule(temp.path(), "hello", true).unwrap();
        let status = std::process::Command::new("cargo")
            .args([
                "build",
                "--release",
                "--offline",
                "--target",
                "wasm32-unknown-unknown",
            ])
            .current_dir(temp.path())
            .status()
            .unwrap();
        assert!(status.success(), "generated Bus v2 guest failed to build");
        assert!(temp
            .path()
            .join("target/wasm32-unknown-unknown/release/hello.wasm")
            .is_file());
    }

    #[test]
    fn generated_content_manifest_points_to_the_created_document() {
        let value = content_manifest("sample-docs");
        let manifest: CapsuleManifest = serde_json::from_value(value.clone()).unwrap();
        manifest.validate().unwrap();
        assert_eq!(value["entrypoint"], "README.md");
        assert_eq!(value["viewer"], "documents");
    }

    #[test]
    fn capsule_names_cannot_escape_the_requested_directory() {
        for name in ["../escape", "Uppercase", "-leading", "trailing-", ""] {
            assert!(validate_capsule_name(name).is_err(), "accepted {name:?}");
        }
        validate_capsule_name("useful-app-2").unwrap();
    }
}
