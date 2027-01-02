//! What the desktop looks like next time. The names of the fields are those of
//! the file that Home has kept since before the view was sealed, so a person
//! finds their desktop again, whichever of the two draws it.
use crate::Px;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub layout: Option<Layout>,
    pub session: Option<Session>,
    pub recent: Vec<String>,
}

/// The first place of the ids is `object:` for a file or folder; an app has its
/// plain name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Layout {
    #[serde(default)]
    pub taskbar: Vec<String>,
    #[serde(default)]
    pub desktop: BTreeMap<String, Spot>,
    #[serde(default)]
    pub desktop_labels: BTreeMap<String, String>,
    #[serde(default)]
    pub desktop_hidden: Vec<String>,
    #[serde(default = "yes")]
    pub desktop_icons_visible: bool,
    #[serde(default)]
    pub setup_reminder_dismissed: bool,
    /// Home has not asked yet what this person would like to do first.
    #[serde(default)]
    pub first_wish_due: bool,
    /// The person's own order on a phone. Nothing before they made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_dock: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_pages: Option<Vec<Vec<String>>>,
}

fn yes() -> bool {
    true
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            taskbar: Vec::new(),
            desktop: BTreeMap::new(),
            desktop_labels: BTreeMap::new(),
            desktop_hidden: Vec::new(),
            desktop_icons_visible: true,
            setup_reminder_dismissed: false,
            first_wish_due: false,
            home_dock: None,
            home_pages: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spot {
    pub x: Px,
    pub y: Px,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub windows: Vec<KeptWindow>,
    #[serde(default)]
    pub desktops: Vec<String>,
    #[serde(default)]
    pub active_stage: String,
    #[serde(default)]
    pub space_order: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeptWindow {
    /// On the way to the page, the window. On the way back, the page's name
    /// for what the app starts with.
    pub id: String,
    pub target: String,
    #[serde(default)]
    pub system_page: bool,
    pub hidden: bool,
    pub active: bool,
    pub maximized: bool,
    pub snap: String,
    pub fullscreen_stage: bool,
    pub desktop_space_id: String,
    pub x: Px,
    pub y: Px,
    pub width: Px,
    pub height: Px,
    pub restore_x: Px,
    pub restore_y: Px,
    pub restore_width: Px,
    pub restore_height: Px,
}
