//! What Library shows: places, folders, files and links, as Home names them.

use serde_json::Value;

use crate::names;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    /// Seen, moved and deleted. Library never follows it.
    Link,
}

/// What may be done with an object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can(u32);

macro_rules! can {
    ($($flag:ident = $bit:literal $name:literal),*) => {
        impl Can {
            $(pub const $flag: Self = Self(1 << $bit);)*

            /// The name that Home uses for it.
            fn named(name: &str) -> Self {
                match name {
                    $($name => Self::$flag,)*
                    _ => Self::default(),
                }
            }
        }
    };
}

can!(
    RENAME = 0 "rename",
    MOVE = 1 "move",
    COPY = 2 "copy",
    TRASH = 3 "trash",
    RESTORE = 4 "restore",
    DELETE = 5 "delete",
    PUBLISH = 6 "publish",
    UNPUBLISH = 7 "unpublish",
    COMPRESS = 8 "compress",
    EXTRACT = 9 "extract",
    REPAIR = 10 "repair",
    DOWNLOAD = 11 "download",
    KEEP = 12 "keep",
    MAKE_FOLDER = 13 "make-folder",
    MAKE_FILE = 14 "make-file",
    PROTECT = 15 "protect"
);

impl Can {
    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Nothing that would change it.
    pub fn reads_only(self) -> bool {
        self.0 & !Self::DOWNLOAD.0 == 0
    }
}

impl std::ops::BitOr for Can {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    No,
    Shared,
    /// Shared, but its stored copy is gone until it is shared again.
    Broken,
    /// Protected content that is for sale.
    Protected,
    /// Published from Documents by an earlier release, apart from what Library
    /// shares. It keeps its name and place until the person unpublishes it.
    Document,
    /// Home could not look whether an earlier release published it.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Viewer {
    pub id: String,
    pub name: String,
}

/// What few objects have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct More {
    /// Why Home does not open it.
    pub blocked: Option<String>,
    pub link: Option<String>,
    /// The folder that something in Trash came from.
    pub was_in: Option<String>,
    pub viewers: Vec<Viewer>,
    pub picture: Option<String>,
    pub content_id: Option<String>,
    /// The people who have it from this person, beside all contacts.
    pub people: Vec<String>,
    /// Where the thing in a Space really is.
    pub source: Option<String>,
    /// Home did not finish moving this folder. Empty Trash leaves it.
    pub unfinished: bool,
    /// Home is still making the small picture of this photo.
    pub waits: bool,
    /// The photo has room for a note that says how it was held.
    pub turns: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub id: Box<str>,
    pub name: Box<str>,
    pub media_type: Box<str>,
    pub revision: Box<str>,
    pub size: u64,
    /// Milliseconds since 1970, 0 when Home does not know it.
    pub created_ms: u64,
    pub modified_ms: u64,
    pub kind: Kind,
    pub can: Can,
    pub sharing: Sharing,
    more: Option<Box<More>>,
}

/// In the place of a revision, for an object of which Home told only a little.
const HINT: &str = "found";

static NO_MORE: More = More {
    blocked: None,
    link: None,
    was_in: None,
    viewers: Vec::new(),
    picture: None,
    content_id: None,
    people: Vec::new(),
    source: None,
    unfinished: false,
    waits: false,
    turns: false,
};

/// The words of one object that a work goes on with, when the folder has long
/// been read again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub kind: Kind,
    pub was_in: Option<String>,
    /// Who has it from this person, beside all contacts.
    pub people: Vec<String>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn some(value: &Value, key: &str) -> Option<String> {
    Some(text(value, key))
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

/// Home may count in seconds or in milliseconds. A time before 1973 in
/// milliseconds is a time in seconds.
fn moment(value: &Value, key: &str) -> u64 {
    match value.get(key).and_then(Value::as_u64).unwrap_or(0) {
        seconds if seconds < 100_000_000_000 => seconds * 1000,
        milliseconds => milliseconds,
    }
}

impl Object {
    /// Nothing when Home sent something without an address.
    pub fn read(value: &Value) -> Option<Self> {
        let id = some(value, "id")?;
        let kind = match text(value, "kind") {
            "folder" | "directory" => Kind::Folder,
            "link" => Kind::Link,
            _ => Kind::File,
        };
        let name = some(value, "name").unwrap_or_else(|| names::last_part(&id).to_string());
        let sharing = match (
            text(value, "sharing"),
            value.get("shared").and_then(Value::as_bool),
        ) {
            ("broken", _) => Sharing::Broken,
            ("protected", _) => Sharing::Protected,
            ("document", _) => Sharing::Document,
            ("shared", _) | (_, Some(true)) => Sharing::Shared,
            _ => Sharing::No,
        };
        let blocked = match value.get("blocked") {
            Some(Value::Bool(true)) => Some("Home cannot open it here".to_string()),
            _ => some(value, "blocked"),
        };
        let mut viewers: Vec<_> = value
            .get("viewers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|viewer| {
                let id = some(viewer, "id")?;
                let name = some(viewer, "name").unwrap_or_else(|| id.clone());
                Some(Viewer { id, name })
            })
            .collect();
        if let (true, Some(id)) = (viewers.is_empty(), some(value, "viewer")) {
            let name = app_name(&id).to_string();
            viewers.push(Viewer { id, name });
        }
        let people = value.get("shared_with").and_then(Value::as_array);
        let people = people.into_iter().flatten().filter_map(Value::as_str);
        let people = people.filter(|name| !name.trim().is_empty());
        let more = More {
            blocked,
            link: some(value, "link").filter(|link| link.starts_with("elastos://")),
            was_in: some(value, "was_in"),
            viewers,
            picture: some(value, "picture"),
            content_id: some(value, "content_id"),
            people: people.map(str::to_string).collect(),
            source: some(value, "source"),
            unfinished: value.get("unfinished") == Some(&Value::Bool(true)),
            waits: false,
            turns: false,
        };
        let can = match value.get("can").and_then(Value::as_array) {
            Some(names) => names
                .iter()
                .filter_map(Value::as_str)
                .fold(Can::default(), |all, name| all | Can::named(name)),
            None => likely(&id, &name, kind, &more, sharing),
        };
        Some(Self {
            media_type: text(value, "media_type").into(),
            revision: text(value, "revision").into(),
            size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
            created_ms: moment(value, "created_at"),
            modified_ms: moment(value, "modified_at"),
            kind,
            can,
            sharing,
            more: (more != NO_MORE).then(|| Box::new(more)),
            id: id.into(),
            name: name.into(),
        })
    }

    /// One of the photos that Home lists by time. `at` is what the clock on the
    /// wall showed when it was taken, as if that were the time of Greenwich.
    pub fn photo(value: &Value) -> Option<Self> {
        let mut photo = Self::read(value)?;
        let seconds = value.get("at").and_then(Value::as_i64).unwrap_or(0);
        photo.modified_ms = u64::try_from(seconds).unwrap_or(0) * 1000;
        photo.can = Can::RENAME | Can::MOVE | Can::COPY | Can::COMPRESS | Can::DOWNLOAD;
        // The full picture can open by address before its revision is known.
        if !photo.revision.trim().is_empty() && !photo.is_hint() {
            photo.can = photo.can | Can::TRASH;
        }
        let state = text(value, "shown");
        // Another state of the photo is another name, so no old picture stays.
        let mark = match value.get("mark") {
            Some(Value::String(mark)) => format!("{mark};"),
            Some(Value::Number(mark)) => format!("{mark};"),
            _ => String::new(),
        };
        let name = || format!("photo:{mark}{}", photo.id);
        let more = More {
            picture: matches!(state, "whole" | "part").then(name),
            waits: state == "waiting",
            turns: value.get("can_turn") == Some(&Value::Bool(true)),
            ..More::default()
        };
        photo.more = (more != NO_MORE).then(|| Box::new(more));
        Some(photo)
    }

    /// Something that Home's search found in some place.
    pub fn hint(value: &Value) -> Option<Self> {
        let mut found = Self::read(value)?;
        found.revision = HINT.into();
        Some(found)
    }

    /// Whether only the search told of it so far.
    pub fn is_hint(&self) -> bool {
        &*self.revision == HINT
    }

    pub fn more(&self) -> &More {
        self.more.as_deref().unwrap_or(&NO_MORE)
    }

    /// The name of this photo as one picture that fills the window.
    pub fn large_picture(&self) -> String {
        let small = self.more().picture.as_deref();
        let named = small.and_then(|name| name.strip_prefix("photo:"));
        format!("photo-large:{}", named.unwrap_or(&self.id))
    }

    pub fn blocked(&self) -> bool {
        self.more().blocked.is_some()
    }

    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }

    pub fn may(&self, what: Can) -> bool {
        !self.blocked() && self.can.has(what)
    }

    /// The object of an answer to `look`. `known` is what Library knew of it.
    pub fn looked_at(answer: &Value, known: Option<&Self>) -> Option<Self> {
        let mut object = Self::read(answer.get("object")?)?;
        if answer.get("unsure").is_some() {
            object.unsure(known);
        }
        Some(object)
    }

    /// Home could not say this time whether it is published. When it said so
    /// before, that is no longer news and no less true. Otherwise nobody knows.
    pub fn unsure(&mut self, known: Option<&Self>) {
        if self.sharing != Sharing::No || self.kind != Kind::File {
            return;
        }
        self.sharing = Sharing::Unknown;
        if known.is_some_and(|known| known.sharing == Sharing::Document) {
            self.sharing = Sharing::Document;
            self.can = self.can | Can::UNPUBLISH;
        }
    }

    /// The person has unpublished it, and Home did that.
    pub fn unpublished(&mut self) {
        if self.sharing == Sharing::Document {
            self.sharing = Sharing::No;
            self.can = Can(self.can.0 & !Can::UNPUBLISH.0);
        }
    }

    /// Whether the person can share it with contacts now.
    pub fn shares(&self) -> bool {
        let others_have_it = matches!(
            self.sharing,
            Sharing::Shared | Sharing::Broken | Sharing::Protected
        );
        !others_have_it && self.may(Can::PUBLISH)
    }

    pub fn item(&self) -> Item {
        Item {
            id: self.id.to_string(),
            name: self.name.to_string(),
            revision: match self.is_hint() {
                true => String::new(),
                false => self.revision.to_string(),
            },
            kind: self.kind,
            was_in: self.more().was_in.clone(),
            people: self.more().people.clone(),
        }
    }

    /// `Folder`, `Link`, or the kind of file.
    pub fn type_name(&self) -> &str {
        match self.kind {
            Kind::Folder => "Folder",
            Kind::Link => "Link",
            Kind::File if self.media_type.is_empty() => "File",
            Kind::File => &self.media_type,
        }
    }

    /// What it is, in a word a person uses. Its exact type stands under
    /// Properties.
    pub fn kind_word(&self) -> &'static str {
        match self.kind {
            Kind::Folder => return "Folder",
            Kind::Link => return "Link",
            Kind::File => {}
        }
        let (kind, name) = (self.media_type.to_lowercase(), self.name.to_lowercase());
        let packed = ["/zip", "/gzip", "/x-tar", "/x-7z-compressed"];
        if names::is_archive(&name) || packed.iter().any(|end| kind.ends_with(end)) {
            return "Packed files";
        }
        let by_type = KINDS
            .iter()
            .find(|(_, types, _)| types.iter().any(|part| kind.contains(part)));
        let ending = name.rsplit_once('.').map_or("", |(_, ending)| ending);
        let by_name = || KINDS.iter().find(|(.., endings)| endings.contains(&ending));
        match by_type.or_else(by_name) {
            Some((word, ..)) => word,
            None if kind.starts_with("text/") => "Text",
            None => "File",
        }
    }

    pub fn icon(&self) -> &'static str {
        match self.kind {
            Kind::Folder => "folder",
            Kind::Link => "link",
            Kind::File if self.media_type.starts_with("image/") => "picture",
            Kind::File if self.media_type.starts_with("video/") => "video",
            Kind::File if self.media_type.starts_with("audio/") => "music",
            Kind::File if names::is_archive(&self.name) => "archive",
            Kind::File
                if self.media_type.starts_with("text/") || self.media_type.contains("pdf") =>
            {
                "document"
            }
            Kind::File => "file",
        }
    }

    /// How Library itself shows this file, when no app does.
    pub fn look(&self) -> Look {
        let name = self.name.to_lowercase();
        let ends = |endings: &[&str]| endings.iter().any(|ending| name.ends_with(ending));
        match &*self.media_type {
            "image/png" | "image/jpeg" | "image/webp" | "image/gif" => Look::Picture,
            kind if kind.starts_with("video/") || kind.starts_with("audio/") => Look::Plays,
            kind if kind.starts_with("text/") => Look::Text,
            _ if ends(&[
                ".txt", ".md", ".json", ".csv", ".log", ".html", ".css", ".js", ".ts", ".rs",
                ".toml", ".yaml", ".yml",
            ]) =>
            {
                Look::Text
            }
            _ => Look::None,
        }
    }
}

/// The word for a kind of file, a part of its type, and its endings.
const KINDS: [(&str, &[&str], &[&str]); 7] = [
    ("PDF", &["/pdf"], &["pdf"]),
    (
        "Photo",
        &["image/"],
        &[
            "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp",
            "svg",
        ],
    ),
    (
        "Video",
        &["video/"],
        &["mp4", "m4v", "mov", "mkv", "webm", "avi"],
    ),
    (
        "Music",
        &["audio/"],
        &["mp3", "m4a", "aac", "flac", "ogg", "opus", "wav"],
    ),
    (
        "Table",
        &["spreadsheet", "ms-excel", "/csv"],
        &["xls", "xlsx", "ods", "csv", "numbers"],
    ),
    (
        "Slides",
        &["presentation", "ms-powerpoint"],
        &["ppt", "pptx", "odp", "key"],
    ),
    (
        "Document",
        &["wordprocessing", "msword", "opendocument.text", "/rtf"],
        &["doc", "docx", "odt", "rtf", "pages"],
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Picture,
    Text,
    /// A film or a sound. Home plays it.
    Plays,
    None,
}

/// What goes for an object of which Home did not say it. Home decides at the
/// call in any case.
fn likely(id: &str, name: &str, kind: Kind, more: &More, sharing: Sharing) -> Can {
    if more.blocked.is_some() {
        return Can::default();
    }
    if in_trash(id) {
        return Can::RESTORE | Can::DELETE;
    }
    if in_spaces(id) {
        return match kind {
            Kind::File => Can::DOWNLOAD,
            _ => Can::default(),
        };
    }
    let moves = Can::RENAME | Can::MOVE | Can::TRASH;
    match kind {
        Kind::Link => moves,
        Kind::Folder => {
            moves
                | Can::COPY
                | Can::COMPRESS
                | Can::DOWNLOAD
                | Can::KEEP
                | Can::MAKE_FOLDER
                | Can::MAKE_FILE
        }
        Kind::File => {
            let shares = match sharing {
                Sharing::No | Sharing::Unknown => Can::PUBLISH,
                Sharing::Document => Can::PUBLISH | Can::UNPUBLISH,
                Sharing::Broken => Can::UNPUBLISH | Can::REPAIR,
                _ => Can::UNPUBLISH,
            };
            let extracts = match names::extracts(name) {
                true => Can::EXTRACT,
                false => Can::default(),
            };
            moves | Can::COPY | Can::COMPRESS | Can::DOWNLOAD | shares | extracts
        }
    }
}

pub fn in_trash(id: &str) -> bool {
    id.contains("/.Trash/")
}

pub fn is_trash(id: &str) -> bool {
    id.trim_end_matches('/').ends_with("/.Trash")
}

/// The place that shows every photo by time, wherever it lies.
pub const PHOTOS: &str = "photos://all";

pub fn is_photos(id: &str) -> bool {
    id == PHOTOS
}

pub fn in_spaces(id: &str) -> bool {
    names::within(id, "localhost://WebSpaces")
}

/// The name of an app that Home opens files with.
fn app_name(id: &str) -> &str {
    match id {
        "documents" => "Documents",
        "archive-manager" => "Archive",
        "media-viewer" => "Media Viewer",
        "gba-emulator" => "GBA Emulator",
        _ => id,
    }
}

/// One of the places at the side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub id: String,
    pub name: String,
    pub kind: PlaceKind,
    /// Whether it holds nothing. Only Public and Trash are asked for it.
    pub empty: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Home,
    Photos,
    Desktop,
    Documents,
    Pictures,
    Videos,
    Music,
    Downloads,
    Public,
    Spaces,
    Trash,
    Other,
}

impl Place {
    pub fn photos() -> Self {
        Self {
            id: PHOTOS.into(),
            name: "Photos".into(),
            kind: PlaceKind::Photos,
            empty: None,
        }
    }

    pub fn read(value: &Value) -> Option<Self> {
        let id = some(value, "id")?;
        let name = some(value, "name").unwrap_or_else(|| names::last_part(&id).to_string());
        let said = text(value, "kind").to_lowercase();
        let kind = PlaceKind::named(&said)
            .or_else(|| is_trash(&id).then_some(PlaceKind::Trash))
            .or_else(|| in_spaces(&id).then_some(PlaceKind::Spaces))
            .or_else(|| PlaceKind::named(&names::last_part(&id).to_lowercase()))
            .unwrap_or(PlaceKind::Other);
        let empty = value.get("empty").and_then(Value::as_bool);
        Some(Self {
            id,
            name,
            kind,
            empty,
        })
    }

    pub fn icon(&self) -> &'static str {
        match self.kind {
            PlaceKind::Home => "home",
            PlaceKind::Documents => "document",
            PlaceKind::Pictures | PlaceKind::Photos => "picture",
            PlaceKind::Videos => "video",
            PlaceKind::Music => "music",
            PlaceKind::Downloads => "download",
            PlaceKind::Public => "people",
            PlaceKind::Spaces => "globe",
            PlaceKind::Trash => "trash",
            PlaceKind::Desktop | PlaceKind::Other => "folder",
        }
    }

    /// An empty Public would only suggest that something is shared: it shows
    /// while it holds items or is open.
    pub fn hidden(&self, here: &str) -> bool {
        self.kind == PlaceKind::Public
            && self.empty != Some(false)
            && !names::within(here, &self.id)
    }
}

impl PlaceKind {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "home" | "principal-root" => Self::Home,
            "desktop" => Self::Desktop,
            "documents" => Self::Documents,
            "pictures" => Self::Pictures,
            "videos" => Self::Videos,
            "music" => Self::Music,
            "downloads" => Self::Downloads,
            "public" => Self::Public,
            "spaces" | "webspaces" | "webspace-root" => Self::Spaces,
            "trash" => Self::Trash,
            _ => return None,
        })
    }
}

/// The place that holds this address: the longest one that fits.
pub fn place_of<'a>(places: &'a [Place], id: &str) -> Option<&'a Place> {
    places
        .iter()
        .filter(|place| names::within(id, &place.id))
        .max_by_key(|place| place.id.len())
}

/// The way from the place to this folder: name and address of each step.
/// Empty when no place holds it.
pub fn steps(places: &[Place], id: &str) -> Vec<(String, String)> {
    let Some(place) = place_of(places, id) else {
        return Vec::new();
    };
    let mut steps = vec![(place.name.clone(), place.id.clone())];
    let mut at = place.id.trim_end_matches('/').to_string();
    for part in id[at.len()..].split('/').filter(|part| !part.is_empty()) {
        at = format!("{at}/{part}");
        steps.push((part.to_string(), at.clone()));
    }
    steps
}

/// `Documents / Letters`, for a sentence.
pub fn path(places: &[Place], id: &str) -> String {
    let steps = steps(places, id);
    let names: Vec<_> = steps.iter().map(|(name, _)| names::shown(name)).collect();
    names.join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROOT: &str = "localhost://Users/me";

    fn read(value: Value) -> Object {
        Object::read(&value).unwrap()
    }

    #[test]
    fn an_object_is_read_with_what_home_says_and_without_it() {
        let whole = read(json!({
            "id": format!("{ROOT}/Pictures/sea.png"), "name": "sea.png", "kind": "file", "media_type": "image/png",
            "size": 12, "created_at": 1_700_000_000, "modified_at": 1_700_000_000_500u64, "revision": "rev:1",
            "picture": "thumb", "shared": true, "link": "elastos://bafy", "viewers": [{"id": "documents", "name": "Documents"}],
            "can": ["rename", "download", "something new"], "something": "new",
        }));
        assert_eq!(whole.created_ms, 1_700_000_000_000);
        assert_eq!(whole.modified_ms, 1_700_000_000_500);
        assert_eq!(whole.sharing, Sharing::Shared);
        assert_eq!(whole.more().link.as_deref(), Some("elastos://bafy"));
        assert_eq!(whole.more().picture.as_deref(), Some("thumb"));
        assert!(whole.may(Can::RENAME) && whole.may(Can::DOWNLOAD) && !whole.may(Can::TRASH));
        assert_eq!((whole.look(), whole.icon()), (Look::Picture, "picture"));

        let bare = read(json!({"id": format!("{ROOT}/Documents/a.zip")}));
        assert_eq!(
            (&*bare.name, bare.kind, bare.type_name()),
            ("a.zip", Kind::File, "File")
        );
        assert!(bare.may(Can::TRASH | Can::EXTRACT | Can::PUBLISH) && !bare.may(Can::RESTORE));
        assert_eq!(bare.more(), &NO_MORE);
        assert!(Object::read(&json!({"name": "no address"})).is_none());
        assert!(Object::read(&json!("text")).is_none());
    }

    #[test]
    fn what_goes_for_an_object_follows_from_where_it_is() {
        let at = |place: &str, kind: &str| read(json!({"id": format!("{place}/x"), "kind": kind}));
        let trashed = at(&format!("{ROOT}/.Trash"), "file");
        assert!(trashed.may(Can::RESTORE | Can::DELETE) && !trashed.may(Can::TRASH));
        let link = at(ROOT, "link");
        assert!(
            link.may(Can::MOVE | Can::TRASH) && !link.may(Can::COPY) && !link.may(Can::DOWNLOAD)
        );
        let space = at("localhost://WebSpaces/Drive", "folder");
        assert_eq!(space.can, Can::default());
        assert!(at("localhost://WebSpaces/Drive", "file").may(Can::DOWNLOAD));
        let blocked =
            read(json!({"id": format!("{ROOT}/x"), "blocked": "Not encrypted", "can": ["trash"]}));
        assert!(blocked.blocked() && !blocked.may(Can::TRASH));
        assert!(read(json!({"id": format!("{ROOT}/x"), "blocked": true})).blocked());
        assert!(
            !read(json!({"id": format!("{ROOT}/x"), "blocked": false, "shared": null})).blocked()
        );
        let broken =
            read(json!({"id": format!("{ROOT}/x.txt"), "shared": true, "sharing": "broken"}));
        assert!(broken.may(Can::REPAIR | Can::UNPUBLISH) && !broken.may(Can::PUBLISH));
    }

    #[test]
    fn a_link_to_a_shared_file_is_only_an_elastos_link() {
        let object = read(json!({"id": format!("{ROOT}/x"), "link": "https://example.org"}));
        assert_eq!(object.more().link, None);
    }

    fn places() -> Vec<Place> {
        [
            json!({"id": ROOT, "name": "Home", "kind": "principal-root"}),
            json!({"id": format!("{ROOT}/Documents"), "name": "Documents", "kind": "directory"}),
            json!({"id": format!("{ROOT}/Public"), "name": "Public", "kind": "public"}),
            json!({"id": "localhost://WebSpaces", "name": "Spaces", "kind": "webspace-root"}),
            json!({"id": format!("{ROOT}/.Trash"), "name": "Trash", "kind": "directory", "empty": false}),
        ]
        .iter()
        .filter_map(Place::read)
        .collect()
    }

    #[test]
    fn a_place_is_known_by_its_kind_or_by_its_address() {
        let kinds: Vec<_> = places().iter().map(|place| place.kind).collect();
        use PlaceKind::*;
        assert_eq!(kinds, [Home, Documents, Public, Spaces, Trash]);
        assert_eq!(places()[4].empty, Some(false));
    }

    #[test]
    fn the_way_to_a_folder_starts_at_the_nearest_place() {
        let places = places();
        let letters = format!("{ROOT}/Documents/Letters/2026");
        assert_eq!(path(&places, &letters), "Documents / Letters / 2026");
        assert_eq!(path(&places, &format!("{ROOT}/Music")), "Home / Music");
        assert_eq!(
            steps(&places, &letters)[1].1,
            format!("{ROOT}/Documents/Letters")
        );
        assert!(steps(&places, "localhost://Users/other").is_empty());
    }

    #[test]
    fn an_empty_public_shows_only_while_it_is_open() {
        let mut public = places()[2].clone();
        assert!(public.hidden(ROOT) && !public.hidden(&format!("{ROOT}/Public/a")));
        public.empty = Some(false);
        assert!(!public.hidden(ROOT));
    }

    #[test]
    fn a_kind_is_a_word_that_a_person_uses() {
        for (name, kind, word) in [
            ("a.pdf", "application/pdf", "PDF"),
            ("a.jpg", "", "Photo"),
            ("a", "image/heic", "Photo"),
            ("a.key", "application/octet-stream", "Slides"),
            ("a.csv", "text/csv", "Table"),
            ("a.docx", "", "Document"),
            ("a.tar.gz", "application/gzip", "Packed files"),
            ("a.md", "text/markdown", "Text"),
            ("monkey", "", "File"),
        ] {
            let object = read(json!({"id": format!("{ROOT}/{name}"), "media_type": kind}));
            assert_eq!(object.kind_word(), word, "{name}");
        }
        let folder = read(json!({"id": "a/b", "kind": "folder"}));
        assert_eq!(folder.kind_word(), "Folder");
    }

    #[test]
    fn pictures_of_other_kinds_are_not_shown_as_pictures() {
        let look = |name: &str, kind: &str| {
            read(json!({"id": format!("{ROOT}/{name}"), "media_type": kind})).look()
        };
        assert_eq!(look("a.svg", "image/svg+xml"), Look::None);
        assert_eq!(look("a.mp4", "video/mp4"), Look::Plays);
        assert_eq!(look("a.toml", "application/octet-stream"), Look::Text);
        assert_eq!(look("a.pdf", "application/pdf"), Look::None);
    }
}
