use super::*;

pub(super) fn sanitize_recent_targets(targets: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for target in targets {
        let value = target.trim();
        if value.is_empty()
            || value.len() > 64
            || !value
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
            || !seen.insert(value.to_string())
        {
            continue;
        }
        out.push(value.to_string());
        if out.len() >= 10 {
            break;
        }
    }
    out
}

pub(super) fn sanitize_home_browser_state_targets(
    data_dir: &std::path::Path,
    state: &mut HomeBrowserStateSummary,
) {
    let known_targets = home_targets(data_dir)
        .into_iter()
        .map(|target| target.target)
        .collect::<BTreeSet<_>>();
    state
        .recent_targets
        .retain(|target| known_targets.contains(target));
    let localhost_root = state.localhost_root.clone();
    state.layout = state
        .layout
        .take()
        .and_then(|layout| sanitize_home_layout_targets(layout, &known_targets, &localhost_root));
    state.session = state
        .session
        .take()
        .and_then(|session| sanitize_home_session_targets(session, &known_targets));
    state.other_sessions = std::mem::take(&mut state.other_sessions)
        .into_iter()
        .filter_map(|session| sanitize_home_session_targets(session, &known_targets))
        .collect();
}

fn sanitize_home_layout_targets(
    mut layout: serde_json::Value,
    known_targets: &BTreeSet<String>,
    localhost_root: &str,
) -> Option<serde_json::Value> {
    let layout_object = layout.as_object_mut()?;
    if let Some(desktop) = layout_object
        .get_mut("desktop")
        .and_then(|value| value.as_object_mut())
    {
        desktop.retain(|entry, _position| {
            known_targets.contains(entry)
                || is_home_desktop_object_layout_entry(localhost_root, entry)
        });
    }
    if let Some(labels) = layout_object
        .get_mut("desktopLabels")
        .and_then(|value| value.as_object_mut())
    {
        labels.retain(|target, _label| known_targets.contains(target));
    }
    if let Some(hidden) = layout_object.get_mut("desktopHidden") {
        *hidden = sanitize_home_target_array(hidden.take(), known_targets);
    }
    if let Some(taskbar) = layout_object.get_mut("taskbar") {
        *taskbar = sanitize_home_target_array(taskbar.take(), known_targets);
    }
    // The phone Home's own arrangement: its Dock row and its pages of apps.
    if let Some(dock) = layout_object.get_mut("homeDock") {
        *dock = sanitize_home_target_array(dock.take(), known_targets);
    }
    if let Some(pages) = layout_object.get_mut("homePages") {
        *pages = sanitize_home_target_pages(pages.take(), known_targets);
    }
    Some(layout)
}

/// Pages of targets: each id once across all pages, empty pages dropped.
fn sanitize_home_target_pages(
    value: serde_json::Value,
    known_targets: &BTreeSet<String>,
) -> serde_json::Value {
    let mut seen = BTreeSet::new();
    let pages = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|page| page.as_array())
        .map(|page| {
            page.iter()
                .filter_map(|target| target.as_str())
                .filter(|target| {
                    known_targets.contains(*target) && seen.insert((*target).to_string())
                })
                .map(|target| serde_json::Value::String(target.to_string()))
                .collect::<Vec<_>>()
        })
        .filter(|page| !page.is_empty())
        .map(serde_json::Value::Array)
        .collect::<Vec<_>>();
    serde_json::Value::Array(pages)
}

fn is_home_desktop_object_layout_entry(localhost_root: &str, entry: &str) -> bool {
    let Some(uri) = entry.strip_prefix("object:") else {
        return false;
    };
    if uri.len() > 2048 || uri.contains('\0') {
        return false;
    }
    let root = localhost_root.trim_end_matches('/');
    if root.is_empty() {
        return false;
    }
    uri == format!("{root}/.Trash") || uri.starts_with(&format!("{root}/Desktop/"))
}

fn sanitize_home_session_targets(
    mut session: serde_json::Value,
    known_targets: &BTreeSet<String>,
) -> Option<serde_json::Value> {
    let session_object = session.as_object_mut()?;
    let retains_agent = session_object.contains_key("agent");
    let Some(windows) = session_object
        .get_mut("windows")
        .and_then(|value| value.as_array_mut())
    else {
        return retains_agent.then_some(session);
    };
    windows.retain(|window| {
        window
            .get("target")
            .and_then(|target| target.as_str())
            .is_some_and(|target| known_targets.contains(target))
    });
    if windows.is_empty() && !retains_agent {
        // The change that closed the last window is still the later one.
        let mut closed = serde_json::json!({ "windows": [], "saved": session.get("saved")? });
        // It stays this browser's list when another one saves.
        if let Some(browser) = session.get("browser_context_id") {
            closed["browser_context_id"] = browser.clone();
        }
        return Some(closed);
    }
    Some(session)
}

fn sanitize_home_target_array(
    value: serde_json::Value,
    known_targets: &BTreeSet<String>,
) -> serde_json::Value {
    let mut seen = BTreeSet::new();
    let targets = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|target| target.as_str())
        .filter(|target| known_targets.contains(*target) && seen.insert((*target).to_string()))
        .map(|target| serde_json::Value::String(target.to_string()))
        .collect::<Vec<_>>();
    serde_json::Value::Array(targets)
}
