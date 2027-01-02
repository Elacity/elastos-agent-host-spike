//! System has two faces. The app shows how a Home is set up; it runs in a
//! process of its own and asks Home. Home's own page does the careful steps:
//! passkeys, the Recovery Kit, updates, models with their keys, agents, and
//! what apps may do.
//!
//! The page is a part of Home's page, so it opens when the app is missing, was
//! refused or does not start. Nobody is kept out of their Home by the app. Its
//! former address leads there (`address`), and a page of an earlier version,
//! which still has it in a frame after an update, reads that Home is newer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::http::HeaderMap;
use url::form_urlencoded;

use super::gateway_home_runtime::capsule_icon_variants;
use super::{
    CapsuleRole, HomeActiveShellCandidate, HomeActiveShellSummary, HomeTargetKind,
    HomeTargetSummary, HOME_CAPSULE_ID, HOME_DESK_SHELL_ID, HOME_GUI_SHELL_ID, SYSTEM_CAPSULE_ID,
};

/// What opens when a person chooses System and names nothing. The other face is
/// one step away in both: `view=app` and `view=page`.
pub(super) const SYSTEM_STARTS_AS_APP: bool = true;

/// How Home's page draws it: neither an app nor a page of its own.
const SETTINGS: &str = "settings";
/// The folder of the page in Home's own package.
const FOLDER: &str = "browser/settings";
/// The query key that names a face.
const FACE: &str = "view";
/// Sections that Home does itself, by the names they have since 2.0.
const CAREFUL: &[&str] = &["account", "security", "models", "agents", "permissions"];

/// Where the page is, or `None` in a Home whose package has none.
pub(in crate::api) fn folder(data_dir: &Path) -> Option<PathBuf> {
    let home = data_dir.join("capsules").join(HOME_CAPSULE_ID);
    let folder = home.join(FOLDER);
    folder.join("page.js").is_file().then_some(folder)
}

/// Where Home opens the page for a person who has its former address: the
/// section and the place in it, and nothing else of that address.
pub(in crate::api) fn address(query: &str) -> String {
    let plain = |word: &str| {
        !word.is_empty()
            && word.len() <= 80
            && word
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
    };
    let mut wanted = form_urlencoded::Serializer::new(String::new());
    let mut section = None;
    let mut focus = None;
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "settings" if plain(&value) => section = Some(value),
            "focus" if plain(&value) => focus = Some(value),
            _ => {}
        }
    }
    wanted.append_pair("settings", section.as_deref().unwrap_or("account"));
    if let Some(focus) = focus.filter(|_| section.is_some()) {
        wanted.append_pair("focus", &focus);
    }
    format!("/home/?{}", wanted.finish())
}

/// Whether this launch of System is one of Home's page. A place that needs a
/// careful step goes there directly, so no app stands between a person and it.
pub(super) fn is_wanted(data_dir: &Path, query: &mut BTreeMap<String, String>) -> bool {
    let face = query.remove(FACE);
    if folder(data_dir).is_none() {
        // An earlier package of System has the page itself.
        return false;
    }
    let is = |key: &str, value: &str| query.get(key).is_some_and(|given| given.trim() == value);
    let careful = CAREFUL.iter().any(|section| is("settings", section))
        || is("focus", "update")
        || query.contains_key("recovery");
    match face.as_deref() {
        Some("app") => false,
        Some("page") => true,
        _ => careful || !SYSTEM_STARTS_AS_APP,
    }
}

/// The app hears where it starts as every app with the larger screen does, in
/// one JSON object. It knows the names of its sections and starts at the first
/// one for any other name.
pub(super) fn say_where_the_app_starts(query: &mut BTreeMap<String, String>) {
    if let Some(section) = query.remove("settings") {
        let start = serde_json::json!({ "settings": section });
        query.insert("start".into(), start.to_string());
    }
}

/// Today's page, and the terminal, say with each look at Home which desktop
/// they know. Whoever says nothing knows the one of before.
const DRAWS: &str = "x-elastos-home-desktop";

/// A page that was open during an update stays what it was until it is loaded
/// again. It knows the Desktop by its former name only, and under any other
/// name it would take down the desktop that stands there, with every window and
/// what is not saved in them. It hears that name, so all of it stays, and its
/// own line says "Home was updated. Reload to finish." The same holds in the
/// first moments after an update, when today's Desktop is not in place yet.
pub(super) fn for_an_older_page(headers: &HeaderMap, shell: &mut HomeActiveShellSummary) {
    let draws = headers
        .get(DRAWS)
        .is_some_and(|name| name == HOME_DESK_SHELL_ID);
    if draws {
        return;
    }
    shell
        .candidates
        .retain(|view| view.name != HOME_DESK_SHELL_ID);
    shell.candidates.push(HomeActiveShellCandidate {
        name: HOME_GUI_SHELL_ID.to_string(),
        title: super::app_shell_title(HOME_DESK_SHELL_ID),
        description: super::app_shell_description(HOME_DESK_SHELL_ID, None),
        route: String::new(),
        role: CapsuleRole::Shell,
        launchable: true,
        trust_state: String::new(),
    });
    if shell.active == HOME_DESK_SHELL_ID {
        shell.active = HOME_GUI_SHELL_ID.to_string();
    }
}

/// The query that opens the page where the app was wanted and did not start.
pub(super) fn instead_of_the_app(mut query: BTreeMap<String, String>) -> BTreeMap<String, String> {
    query.insert(FACE.into(), "page".into());
    query
}

/// System in the list of apps, as Home's own page.
pub(super) fn summary(data_dir: &Path) -> Option<HomeTargetSummary> {
    folder(data_dir)?;
    // Its icon is the app's, where the app is installed.
    let app = data_dir.join("capsules").join(SYSTEM_CAPSULE_ID);
    let manifest = crate::api::capsule_inventory::load_capsule_manifest(&app, SYSTEM_CAPSULE_ID);
    let icon = manifest.map_or_else(Vec::new, |manifest| {
        let icon = manifest.icon.as_deref();
        capsule_icon_variants(SYSTEM_CAPSULE_ID, &manifest.entrypoint, icon)
    });
    Some(HomeTargetSummary {
        destination: None,
        target: SYSTEM_CAPSULE_ID.to_string(),
        window_policy: Some(elastos_common::CapsuleWindowPolicy::Single),
        title: super::app_shell_title(SYSTEM_CAPSULE_ID),
        description: super::app_shell_description(SYSTEM_CAPSULE_ID, None),
        route: String::new(),
        attach_kind: SETTINGS.to_string(),
        role: CapsuleRole::App,
        target_kind: HomeTargetKind::App,
        viewer: None,
        viewer_title: None,
        icon,
    })
}

/// System is always in the list. It is Home's page until the app is what opens,
/// and wherever the app is not installed or cannot be opened.
pub(super) fn put_system_in(data_dir: &Path, targets: &mut Vec<HomeTargetSummary>) {
    let place = targets
        .iter()
        .position(|app| app.target == SYSTEM_CAPSULE_ID);
    if place.is_some() && SYSTEM_STARTS_AS_APP {
        return;
    }
    let Some(page) = summary(data_dir) else {
        return;
    };
    match place {
        Some(place) => targets[place] = page,
        None => targets.push(page),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(with_page: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if with_page {
            let folder = dir.path().join("capsules/home").join(FOLDER);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("page.js"), "page").unwrap();
        }
        dir
    }

    fn wants(home: &tempfile::TempDir, query: &[(&str, &str)]) -> bool {
        let pair = |(key, value): &(&str, &str)| (key.to_string(), value.to_string());
        let mut query: BTreeMap<_, _> = query.iter().map(pair).collect();
        let wanted = is_wanted(home.path(), &mut query);
        assert!(!query.contains_key(FACE), "the page does not read it");
        wanted
    }

    #[test]
    fn a_careful_step_never_goes_through_the_app() {
        let home = home(true);
        for query in [
            &[("settings", "account")][..],
            &[("settings", "security")],
            &[("settings", "security"), ("recovery", "import")],
            &[("settings", "about"), ("focus", "update")],
            &[("settings", "models"), ("focus", "www")],
            &[("settings", "agents")],
            &[("settings", "permissions")],
            &[("view", "page")],
            &[("view", "page"), ("settings", "sharing")],
        ] {
            assert!(wants(&home, query), "{query:?}");
        }
        assert!(!wants(&home, &[("view", "app")]));
        assert!(!wants(&home, &[("view", "app"), ("settings", "security")]));
        assert_eq!(wants(&home, &[]), !SYSTEM_STARTS_AS_APP);
        assert_eq!(
            wants(&home, &[("settings", "shell")]),
            !SYSTEM_STARTS_AS_APP
        );
    }

    #[test]
    fn its_former_address_leads_to_the_same_place_in_home() {
        for (query, place) in [
            ("", "/home/?settings=account"),
            (
                "home_origin=http%3A%2F%2Flocalhost",
                "/home/?settings=account",
            ),
            (
                "settings=about&focus=update",
                "/home/?settings=about&focus=update",
            ),
            (
                "settings=agents&focus=agent:v2:0f&home_token=secret",
                "/home/?settings=agents&focus=agent%3Av2%3A0f",
            ),
            ("focus=update", "/home/?settings=account"),
            (
                "settings=%2F%2Fevil.example&focus=x",
                "/home/?settings=account",
            ),
        ] {
            assert_eq!(address(query), place, "{query}");
        }
    }

    #[test]
    fn a_home_without_the_page_opens_what_its_system_package_has() {
        let home = home(false);
        assert!(!wants(&home, &[("view", "page")]));
        assert!(!wants(&home, &[("settings", "security")]));
        assert!(summary(home.path()).is_none());
        let mut targets = Vec::new();
        put_system_in(home.path(), &mut targets);
        assert!(targets.is_empty());
    }

    #[test]
    fn system_is_in_the_list_without_its_app() {
        let home = home(true);
        let mut targets = Vec::new();
        put_system_in(home.path(), &mut targets);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].target, "system");
        assert_eq!(targets[0].route, "");
        assert_eq!(targets[0].attach_kind, SETTINGS);
        put_system_in(home.path(), &mut targets);
        assert_eq!(targets.len(), 1);
        let query = instead_of_the_app([("settings".into(), "shell".into())].into());
        assert!(wants(
            &home,
            &[("settings", &query["settings"]), (FACE, &query[FACE])]
        ));
    }
}
