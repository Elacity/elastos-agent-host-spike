use super::*;

pub(super) fn gather_roots(data_dir: &Path) -> Vec<RootStatus> {
    ALL_ROOTS
        .iter()
        .map(|root| {
            let path = if FILE_BACKED_ROOTS.contains(root) {
                Some(data_dir.join(root))
            } else {
                None
            };
            let (description, example) = root_descriptor(root);

            RootStatus {
                name: (*root).to_string(),
                kind: if DYNAMIC_ROOTS.contains(root) {
                    "dynamic".to_string()
                } else {
                    "file-backed".to_string()
                },
                uri: format!("localhost://{}", root),
                exists: path.as_ref().is_some_and(|p| p.exists()),
                path: path.map(|p| p.display().to_string()),
                description: description.to_string(),
                example: example.to_string(),
            }
        })
        .collect()
}

pub(super) fn gather_components(data_dir: &Path) -> Vec<ComponentStatus> {
    COMPONENTS
        .iter()
        .map(|(name, kind)| {
            let installed_path = data_dir.join("bin").join(name);
            let resolved_path = crate::find_installed_provider_binary(name);
            let installed = installed_path.is_file();
            let (available, source) = match resolved_path.as_ref() {
                Some(path) if path == &installed_path => {
                    if crate::setup::verify_installed_component(data_dir, name, path).is_ok() {
                        (true, "installed")
                    } else {
                        (false, "stale")
                    }
                }
                None => (false, "missing"),
                Some(_) => (true, "installed"),
            };

            ComponentStatus {
                name: (*name).to_string(),
                kind: (*kind).to_string(),
                installed,
                available,
                source: source.to_string(),
                installed_path: installed_path.display().to_string(),
                resolved_path: resolved_path.map(|path| path.display().to_string()),
            }
        })
        .collect()
}

pub(super) fn gather_cached_capsules(data_dir: &Path) -> Vec<String> {
    let mut entries = Vec::new();
    let cache_dir = data_dir.join("capsules");
    if let Ok(read_dir) = fs::read_dir(cache_dir) {
        for entry in read_dir.flatten() {
            if entry.path().is_dir() {
                entries.push(entry.file_name().to_string_lossy().to_string());
            }
        }
    }
    entries.sort();
    entries
}

/// Discover installed capsules and produce launch actions for user-facing ones.
///
/// Uses the installed-active catalog and keeps only capsules whose canonical
/// projection declares an available CLI surface.
pub(super) fn gather_capsule_actions(catalog: &serde_json::Value) -> Vec<ActionInfo> {
    let mut actions = Vec::new();
    let capsules = catalog["capsules"]
        .as_array()
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    for capsule in capsules {
        if !catalog_capsule_has_cli_projection(capsule) {
            continue;
        }
        let Some(name) = capsule.get("name").and_then(|value| value.as_str()) else {
            continue;
        };
        let label = capsule
            .get("title")
            .and_then(|value| value.as_str())
            .unwrap_or(name);
        let description = capsule
            .get("description")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        let command = format!(
            "elastos capsule {} --lifecycle interactive --interactive",
            name
        );
        actions.push(ActionInfo {
            id: format!("capsule-{}", name),
            label: label.to_string(),
            description: description.to_string(),
            command,
            ready: true,
            reason: None,
        });
    }
    actions.sort_by(|a, b| a.label.cmp(&b.label));
    actions
}
