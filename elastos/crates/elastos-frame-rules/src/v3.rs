//! The larger screen of an app, `elastos:ui@0.3`: its limits, its words and
//! its checks. Home, the worker and the app library all call these.
//! `docs/UI_V03.md` gives the reason for every number.

mod check;
mod model;
mod seen;
mod services;

pub use check::*;
pub use model::*;
pub use seen::*;
pub use services::*;

pub const MAX_WINDOWS: usize = 8;
pub const MAX_ELEMENTS: usize = 2_000;
pub const MAX_DEPTH: usize = 12;
/// All words of a screen, and [`ELEMENT_WEIGHT`] for each element.
pub const MAX_SCREEN_BYTES: usize = 512 * 1024;
pub const ELEMENT_WEIGHT: usize = 128;
pub const MAX_ELEMENT_TEXT: usize = 64 * 1024;
pub const MAX_SPANS: usize = 1_000;
pub const MAX_LABEL: usize = 200;
pub const MAX_NOTE: usize = 1_000;
pub const MAX_ID: usize = 64;
pub const MAX_KEY: usize = 128;
pub const MAX_OPTIONS: usize = 500;
pub const MAX_MENU_ITEMS: usize = 64;
pub const MAX_PAGES: usize = 32;
pub const MAX_EDITS: usize = 500;
pub const MAX_LINE: usize = 4 * 1024;
pub const MAX_LINES: usize = 64 * 1024;
pub const MAX_FORM_FIELDS: usize = 200;
pub const MAX_LINK: usize = 2_048;

pub const MAX_ROWS: u32 = 200_000;
pub const MAX_PART_ROWS: usize = 200;
pub const MAX_PART_BYTES: usize = 256 * 1024;
pub const ROW_WEIGHT: usize = 128;
pub const MAX_KEPT_ROWS: usize = 2_000;
pub const MAX_COLUMNS: usize = 16;
pub const MAX_CELL: usize = 64 * 1024;
pub const MAX_ROW_BUTTONS: usize = 4;
pub const MAX_ROW_BADGES: usize = 4;
pub const MAX_CHOSEN: usize = 1_000;
pub const MAX_LEVEL: u8 = 16;

pub const MAX_TEXT: usize = 1024 * 1024;
pub const MAX_EDITORS: usize = 4;
pub const MAX_TEXT_PART: usize = 256 * 1024;
pub const MAX_MARKS: usize = 4_096;

pub const MAX_PICTURE: usize = 8 * 1024 * 1024;
pub const MAX_PICTURES: usize = 128;
pub const MAX_PICTURES_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_FILE_PICTURE: usize = 32 * 1024 * 1024;
pub const MAX_PICTURE_SIDE: u32 = 16_384;
pub const MAX_PICTURE_PIXELS: u64 = 64_000_000;

pub const MAX_FILE: u64 = 100 * 1024 * 1024;
/// A file for the person's device: a folder of 1 GiB that Library packed, with
/// the names of what is in it.
pub const MAX_DEVICE_FILE: u64 = 1_152 * 1024 * 1024;
pub const MAX_PART: usize = 1024 * 1024;
pub const MAX_FILES: usize = 100;
pub const MAX_SAVES: usize = 4;
/// All files that one run of an app holds in Home, brought in and on their way
/// out.
pub const MAX_HELD_FILES: u64 = 1024 * 1024 * 1024;

pub const MAX_TASKS: usize = 8;
pub const TASK_SECONDS: u64 = 30 * 60;
pub const MAX_RESULT: usize = 16 * 1024 * 1024;
pub const MAX_PARAMS: usize = 1024 * 1024;
pub const MAX_ANSWER: usize = 1024 * 1024;
pub const CALLS_PER_MINUTE: usize = 240;
pub const MAX_OPEN_CALLS: usize = 8;
pub const SERVICE_SECONDS: u64 = 30;
/// How long Home's own question to the person stands.
pub const QUESTION_SECONDS: u64 = 5 * 60;
pub const MAX_COPY: usize = 256 * 1024;
pub const MAX_START: usize = 4 * 1024;
pub const PRESS_SECONDS: u64 = 10;
pub const MAX_BADGE: u32 = 9_999;

pub const FRAMES_PER_SECOND: u32 = 60;
pub const MAX_SURFACE_WIDTH: u32 = 1_920;
pub const MAX_SURFACE_HEIGHT: u32 = 1_080;
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
pub const MAX_FRAME_BYTES_PER_SECOND: usize = 40 * 1024 * 1024;
pub const MAX_SURFACES: usize = 2;
pub const MIN_RATE: u32 = 8_000;
pub const MAX_RATE: u32 = 48_000;
pub const MAX_WAITING_SOUND_MS: u32 = 250;
pub const MAX_WAITING_EVENTS: usize = 1_024;
pub const MAX_EVENTS: usize = 64;
pub const MAX_WAIT_MS: u32 = 30_000;

/// Steps a second that an app may work: nobody looks, a person looks, a person
/// looks at a surface that moves.
pub const WORK_HIDDEN: u64 = 4_000_000;
pub const WORK_SHOWN: u64 = 400_000_000;
pub const WORK_MOVING: u64 = 1_500_000_000;

/// The name of a file that a person or Home gave to a run of an app: this, and
/// a word that means nothing elsewhere. An app asks for the right to it by this
/// name, and names it so in a call that is about the file.
pub const GIVEN: &str = "localhost://picker/given/";

pub const NEEDS_PRESS: &str = "this needs a press of the person";
pub const BUSY: &str = "The app is busy. Try again.";

/// The names of [`Button::icon`] and its like. Home draws them.
pub const ICONS: &[&str] = &[
    "home", "back", "forward", "up", "down", "close", "check", "plus", "minus", "search", "menu",
    "more", "settings", "edit", "trash", "restore", "copy", "cut", "paste", "save", "download",
    "upload", "share", "link", "open", "folder", "file", "document", "picture", "music", "video",
    "archive", "person", "people", "chat", "mail", "bell", "star", "heart", "lock", "unlock",
    "key", "shield", "wallet", "card", "send", "receive", "refresh", "play", "pause", "stop",
    "next", "previous", "volume", "mute", "keyboard", "game", "globe", "calendar", "clock", "info",
    "warning", "error", "question", "eye", "eye-off", "filter", "sort", "list", "grid", "table",
    "code", "terminal", "pin", "flag", "tag", "sun", "moon",
];

/// The kinds of picture Home shows. An SVG can name addresses and hold
/// programs, so it is none of them.
pub const PICTURE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/webp", "image/gif"];
