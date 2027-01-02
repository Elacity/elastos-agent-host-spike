//! Viewer: the app that opens a PDF, a picture, a film, a sound, a table, a
//! document, slides or a text file that no other app of Home has for its own.
//!
//! Opening a file is the permission, for that one file. The launch grant of
//! Viewer names the file, and the app's only question to Home is "the file":
//! it never names one. The part that takes the file apart runs in a frame of
//! its own under [`READING_RULES`], which leave it nothing to ask or to reach.

/// Its name is reserved for the release's own.
pub(crate) const FILE_VIEWER_APP: &str = "file-viewer";

/// The endings it opens. `capsule.json` and `kinds.js` of the app have the
/// same list; a test here and one there keep them equal.
const ENDINGS: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "jfif", "gif", "webp", "avif", "bmp", "ico", "svg", "heic",
    "heif", "tif", "tiff", "mp4", "m4v", "mov", "webm", "ogv", "mkv", "mk3d", "3gp", "3g2", "avi",
    "mpg", "mpeg", "vob", "m2t", "m2ts", "mts", "wmv", "asf", "flv", "f4v", "mp3", "mp2", "m2a",
    "mpa", "m4a", "m4b", "aac", "wav", "flac", "ogg", "oga", "opus", "mka", "wma", "aif", "aiff",
    "csv", "tsv", "xlsx", "xlsm", "ods", "docx", "docm", "odt", "pptx", "pptm", "ppsx", "odp",
    "json", "log", "xml", "yaml", "yml", "toml", "ini", "srt", "vtt", "html", "htm", "css", "js",
    "mjs", "rs", "py", "sh", "sql",
];

/// The rules of the app's own page. `HOME` stands for this Home's address. It has
/// a browser tab of its own and stands in no frame.
const PAGE_RULES: &str = "sandbox allow-scripts allow-forms; default-src 'none'; script-src 'self' HOME; style-src HOME; font-src HOME; img-src HOME; connect-src HOME; frame-src HOME; media-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The rules of every other document of the app: the frame that reads the
/// file. It may load its own program and draw, and nothing else. `wasm` is for
/// one kind of picture inside a PDF.
const READING_RULES: &str = "sandbox allow-scripts; default-src 'none'; script-src 'self' 'wasm-unsafe-eval' HOME; style-src HOME; font-src blob: data:; img-src blob: data:; media-src blob:; connect-src 'none'; frame-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";

/// Whether Viewer opens a file of this name.
pub(crate) fn opens(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    name.rsplit_once('.')
        .is_some_and(|(_, ending)| ENDINGS.contains(&ending))
}

/// Whether an address can be the one of a file in a person's Library. Library
/// decides then whether the file is there and whose it is.
pub(crate) fn may_be_opened(uri: &str) -> bool {
    uri.len() <= crate::documents::DOCUMENT_URI_MAX_BYTES
        && uri.strip_prefix("localhost://").is_some_and(|path| {
            path.contains('/')
                && !path.chars().any(char::is_control)
                && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        })
}

/// The page rules for one document of the app.
pub(crate) fn page_rules(home_source: &str, entrypoint: bool) -> String {
    let rules = if entrypoint {
        PAGE_RULES
    } else {
        READING_RULES
    };
    rules.replace("HOME", home_source)
}

/// The last part of a file's address, as a title: at most 200 bytes, and a sign
/// that would turn the words around it is shown as one that does not.
pub(crate) fn title(uri: &str) -> String {
    let name: String = uri
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|sign| !sign.is_control())
        .map(|sign| match sign {
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => '\u{fffd}',
            other => other,
        })
        .collect();
    name[..name.floor_char_boundary(200)].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_endings_is_the_one_of_the_app() {
        let manifest: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../capsules/file-viewer/capsule.json"
        ))
        .unwrap();
        assert_eq!(manifest["name"], FILE_VIEWER_APP);
        assert_eq!(manifest["role"], "viewer");
        let accepts =
            &manifest["interfaces"][0]["methods"][0]["input_schema"]["accepts"][0]["extensions"];
        let told: Vec<_> = accepts
            .as_array()
            .unwrap()
            .iter()
            .map(|ending| ending.as_str().unwrap().trim_start_matches('.'))
            .collect();
        assert_eq!(told, ENDINGS);
        assert!(manifest.get("permissions").is_none(), "it asks for nothing");
    }

    #[test]
    fn a_name_decides_what_viewer_opens() {
        for name in [
            "Rent contract 2027.pdf",
            "a/b.c/SCAN.PDF",
            "Käse.csv",
            "photo.heic",
            "a.b.xlsx",
        ] {
            assert!(opens(name), "{name}");
        }
        // Other apps have these, or no app shows them.
        for name in [
            "notes.md",
            "plan.txt",
            "trip.zip",
            "game.gba",
            "old.doc",
            "old.xls",
            "setup.exe",
            "pdf",
            "a.pdf/b",
            "",
            "run.command",
        ] {
            assert!(!opens(name), "{name}");
        }
    }

    #[test]
    fn only_the_address_of_a_file_is_one() {
        assert!(may_be_opened("localhost://Users/a/Documents/Rent 2027.pdf"));
        assert!(may_be_opened("localhost://WebSpaces/Elastos/a.pdf"));
        for uri in [
            "file-viewer",
            "",
            "localhost://",
            "localhost://a.pdf",
            "localhost://Users/a/../b/c.pdf",
            "localhost://Users//c.pdf",
            "localhost://Users/a/",
            "localhost://Users/a/b\n.pdf",
            "https://example.org/a.pdf",
            "elastos://bafy/a.pdf",
        ] {
            assert!(!may_be_opened(uri), "{uri}");
        }
    }

    #[test]
    fn the_frame_that_reads_has_nothing_to_ask_and_nowhere_to_go() {
        let rules = page_rules("https://home.example", false);
        let part = |name: &str| {
            rules
                .split("; ")
                .find(|rule| rule.split(' ').next() == Some(name))
                .unwrap_or_else(|| panic!("{name} is missing"))
                .to_string()
        };
        assert_eq!(part("sandbox"), "sandbox allow-scripts");
        for closed in [
            "default-src",
            "connect-src",
            "frame-src",
            "worker-src",
            "object-src",
            "base-uri",
            "form-action",
        ] {
            assert_eq!(part(closed), format!("{closed} 'none'"));
        }
        // Pictures, films and letters come from the file in its hand, never
        // from an address, where a file could leave a trace.
        for own in ["img-src", "media-src", "font-src"] {
            assert!(!part(own).contains("home.example"), "{own}");
        }
        assert!(!rules.contains("HOME") && !rules.contains("'unsafe-eval'"));
        assert!(!rules.contains("unsafe-inline"));

        let page = page_rules("https://home.example", true);
        assert!(page.contains("connect-src https://home.example;"));
        assert!(page.contains("frame-src https://home.example;"));
        assert!(!page.contains("allow-downloads") && !page.contains("allow-popups"));
    }

    #[test]
    fn a_title_cannot_turn_the_words_around_it() {
        assert_eq!(
            title("localhost://Users/a/Documents/Rent 2027.pdf"),
            "Rent 2027.pdf"
        );
        assert!(!title("localhost://Users/a/\u{202e}fdp.exe").contains('\u{202e}'));
        assert!(title(&format!("localhost://Users/a/{}.pdf", "ä".repeat(300))).len() <= 200);
    }
}
