use super::*;
use elastos_common::RequirementKind;

pub(super) fn validate_publishable_manifest(
    path: &Path,
    manifest: &CapsuleManifest,
) -> anyhow::Result<()> {
    manifest
        .validate()
        .map_err(anyhow::Error::msg)
        .with_context(|| {
            format!(
                say!("cli.invalid_capsule_manifest_path"),
                path = path.display()
            )
        })?;

    if manifest
        .description
        .as_deref()
        .is_none_or(|value| value.trim().is_empty())
    {
        anyhow::bail!(
            say!("cli.capsule_manifest_path_must_declare_a"),
            path = path.display()
        );
    }
    let author = manifest
        .author
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                say!("cli.capsule_manifest_path_must_declare_an_author"),
                path = path.display()
            )
        })?;
    if matches!(author, "local-development" | "example-publisher") {
        anyhow::bail!(
            say!("cli.capsule_manifest_path_still_uses_placeholder"),
            path = path.display(),
            author = author
        );
    }

    Ok(())
}

pub(super) fn load_capsule_manifests(
    workspace_root: &Path,
) -> anyhow::Result<BTreeMap<String, CapsuleManifest>> {
    let mut manifests = BTreeMap::new();
    for rel in ["capsules", "elastos/capsules"] {
        let base = workspace_root.join(rel);
        if !base.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&base)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let capsule_json = capsule_source(entry.path()).join("capsule.json");
            if !capsule_json.is_file() {
                continue;
            }
            let manifest: CapsuleManifest = serde_json::from_slice(
                &elastos_common::capsule_manifest_file::read(&capsule_json)?,
            )
            .with_context(|| {
                format!(
                    say!("cli.failed_to_parse_capsule_json"),
                    capsule_json = capsule_json.display()
                )
            })?;
            validate_publishable_manifest(&capsule_json, &manifest)?;
            if let Some(existing) = manifests.insert(manifest.name.clone(), manifest) {
                anyhow::bail!(
                    say!("cli.duplicate_capsule_name_discovered_while"),
                    name = existing.name
                );
            }
        }
    }
    Ok(manifests)
}

pub(super) fn publish_profile_capsules(
    profile: &str,
    available: &[String],
) -> anyhow::Result<Vec<String>> {
    let mut selected = match profile {
        "home" => HOME_PUBLISH_CAPSULES
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
        "providers" => vec![
            "availability-provider".to_string(),
            "chain-provider".to_string(),
            "content-block-graph-provider".to_string(),
            "did-provider".to_string(),
            "exit-provider".to_string(),
            "ipfs-provider".to_string(),
            "net-provider".to_string(),
            "object-provider".to_string(),
            "localhost-provider".to_string(),
            "tunnel-provider".to_string(),
            "wallet-provider".to_string(),
            "webspace-provider".to_string(),
        ],
        "full" => available
            .iter()
            .filter(|name| !RETIRED_PRODUCT_CAPSULES.contains(&name.as_str()))
            .cloned()
            .collect(),
        other => {
            anyhow::bail!(
                say!("cli.unknown_publish_profile_the_other_available"),
                the_other = other
            );
        }
    };
    selected.sort();
    selected.dedup();
    Ok(selected)
}

pub(super) fn select_capsules(
    profile: &str,
    requested: &[String],
    manifests: &BTreeMap<String, CapsuleManifest>,
) -> anyhow::Result<Vec<String>> {
    let requested = if requested.is_empty() {
        publish_profile_capsules(profile, &manifests.keys().cloned().collect::<Vec<_>>())?
    } else {
        requested
            .iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
    };

    let mut selected = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let available = manifests.keys().cloned().collect::<Vec<_>>();
    for name in &requested {
        expand_capsule_dependencies(name, manifests, &available, &mut visiting, &mut selected)?;
    }
    Ok(selected.into_iter().collect())
}

fn expand_capsule_dependencies(
    name: &str,
    manifests: &BTreeMap<String, CapsuleManifest>,
    available: &[String],
    visiting: &mut BTreeSet<String>,
    selected: &mut BTreeSet<String>,
) -> anyhow::Result<()> {
    if RETIRED_PRODUCT_CAPSULES.contains(&name) {
        anyhow::bail!(
            say!("cli.capsule_name_is_retired_and_cannot_be"),
            name = name
        );
    }
    let Some(manifest) = manifests.get(name) else {
        anyhow::bail!(
            say!("cli.unknown_capsule_name_available_capsules"),
            name = name,
            available = available.join(", ")
        );
    };

    if selected.contains(name) {
        return Ok(());
    }
    if !visiting.insert(name.to_string()) {
        anyhow::bail!(
            say!("cli.capsule_dependency_cycle_detected_while"),
            name = name
        );
    }

    for requirement in &manifest.requires {
        if requirement.kind == RequirementKind::Capsule {
            if !manifests.contains_key(&requirement.name) {
                anyhow::bail!(
                    say!("cli.capsule_name_requires_capsule_name_2_but_it"),
                    name = name,
                    name_2 = requirement.name
                );
            }
            expand_capsule_dependencies(
                &requirement.name,
                manifests,
                available,
                visiting,
                selected,
            )?;
        }
    }

    visiting.remove(name);
    selected.insert(name.to_string());
    Ok(())
}
