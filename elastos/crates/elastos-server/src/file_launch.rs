//! A file of the person's Library that opens in a viewer with the larger
//! screen. Home looks the file up as Library does, and only for an app that
//! Library itself would open it with. It holds the file for as long as the
//! window is open, and the app reads it as `localhost://launch/opened`: this
//! one file, and no name of it that leads anywhere else.

use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, ensure, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use elastos_common::localhost::canonicalize_resource_uri;
use elastos_common::{CapsuleManifest, CapsuleRole};
use elastos_runtime::provider::ProviderRegistry;
use serde_json::{json, Value};

use crate::resource_bridge::LAUNCH_OPENED;

/// Said in the app, which opens all the same.
pub(crate) const NOT_OPENED: &str = say!("server.this_file_could_not_be_opened_is_it_still_in");
pub(crate) const TOO_LARGE: &str = say!("server.this_file_is_too_large_to_open_here_you_can");

/// Whether Home hands files to this app when it opens it: a viewer with the
/// larger screen that asks for the file it is opened with. A viewer of games
/// has more to it.
pub(crate) fn takes_files(manifest: &CapsuleManifest) -> bool {
    manifest.role == CapsuleRole::Viewer
        && manifest.wit_interfaces.contains_key("elastos:ui@0.3")
        && manifest
            .asks
            .iter()
            .any(|ask| canonicalize_resource_uri(&ask.resource) == LAUNCH_OPENED)
        && !crate::game_launch::is_game_viewer(manifest)
}

/// Asks Library for this person.
pub(crate) struct Library<'a> {
    pub home_dir: &'a Path,
    pub registry: &'a Arc<ProviderRegistry>,
    pub person: &'a str,
}

/// A file as Library knows it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Found {
    /// Home's own name for it, whichever way it was asked for.
    uri: String,
    pub name: String,
    pub size: u64,
}

impl Library<'_> {
    async fn ask(&self, operation: &str, uri: &str) -> Result<Value> {
        let request = json!({ "op": operation, "uri": uri, "principal_id": self.person });
        // The Runtime that starts apps can be another process than the one with
        // Library's helper. A person's own files are looked up here, with the
        // same checks. Only Spaces are somewhere else.
        let mut answer = if crate::library::is_webspace_uri(uri) {
            let registry = Arc::clone(self.registry);
            let asked = crate::library::handle_object_provider_runtime_request;
            asked(self.home_dir, registry, &request).await
        } else {
            let home = self.home_dir.to_path_buf();
            let looks = move || crate::library::handle_object_provider_raw_request(&home, &request);
            tokio::task::spawn_blocking(looks).await?
        };
        match answer["status"].as_str() {
            Some("ok") => Ok(answer["data"].take()),
            _ => Err(anyhow!("Library said {}", answer["code"])),
        }
    }

    /// The file, if Library opens it with `viewer`.
    pub(crate) async fn find(&self, uri: &str, viewer: &str) -> Result<Found> {
        let object = self.ask("stat", uri).await?["object"].take();
        let viewers = object["viewers"].as_array().into_iter().flatten();
        let opens = viewers.into_iter().any(|it| it["id"] == viewer);
        ensure!(opens, "Library does not open this file with {viewer}");
        let field = |name: &str| object[name].as_str().map(str::to_owned);
        let found = field("uri").zip(field("name"));
        let (uri, name) = found.context("Library gave no name")?;
        let size = object["size"].as_u64().unwrap_or_default();
        Ok(Found { uri, name, size })
    }

    pub(crate) async fn bytes(&self, file: &Found) -> Result<Vec<u8>> {
        let content = self.ask("read", &file.uri).await?;
        let content = content["data"].as_str().or(content.as_str());
        Ok(STANDARD.decode(content.context("Library gave no bytes")?)?)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn manifest(name: &str) -> CapsuleManifest {
        let text = match name {
            "media-viewer" => include_str!("../../../../capsules/media-viewer/capsule.json"),
            "gba-emulator" => include_str!("../../../../capsules/gba-emulator/capsule.json"),
            _ => include_str!("../../../../capsules/documents/capsule.json"),
        };
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn older_launch_spelling_keeps_file_and_game_viewers_distinct() {
        let mut file = manifest("media-viewer");
        let mut game = manifest("gba-emulator");
        for viewer in [&mut file, &mut game] {
            for ask in &mut viewer.asks {
                ask.resource = ask
                    .resource
                    .replace("localhost://launch/", "elastos://launch/");
            }
            viewer.validate().unwrap();
        }
        assert!(takes_files(&file));
        assert!(!crate::game_launch::is_game_viewer(&file));
        assert!(crate::game_launch::is_game_viewer(&game));
        assert!(!takes_files(&game));
    }

    #[test]
    fn a_viewer_with_the_larger_screen_takes_files_and_no_other_app() {
        let viewer = manifest("media-viewer");
        viewer.validate().unwrap();
        assert!(takes_files(&viewer));
        assert!(!takes_files(&manifest("gba-emulator")));
        assert!(!takes_files(&manifest("documents")));
        let mut app = viewer.clone();
        app.role = CapsuleRole::App;
        assert!(!takes_files(&app));
        let mut silent = viewer.clone();
        silent.asks.retain(|ask| ask.resource != LAUNCH_OPENED);
        assert!(!takes_files(&silent));
        let mut page = viewer;
        page.wit_interfaces.remove("elastos:ui@0.3");
        assert!(!takes_files(&page));
    }
}
