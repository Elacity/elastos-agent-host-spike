//! The rules for the text of a message: what in it is a web address, a shared
//! file or somebody's ID, what a file is called, and how large it is in words.

/// The longest file name, in UTF-8 bytes, that Chat passes on with a shared
/// file. Home writes a file through a temporary name of 22 bytes more under
/// the 255 bytes of a file name; 200 leaves room for the `-2` a duplicate gets.
/// Home, Documents and Library apply the same rule.
const SHARED_FILE_NAME_MAX_BYTES: usize = 200;
/// An ending longer than this is part of the name when a name is cut.
const SHARED_FILE_EXTENSION_MAX_BYTES: usize = 16;

/// One run of a Text message: plain text, a web address, or a shared file link.
#[derive(Debug, PartialEq, Eq)]
pub enum TextSegment<'a> {
    Text(&'a str),
    Link(&'a str),
}

pub fn is_shared_file_uri(uri: &str) -> bool {
    uri.strip_prefix("elastos://").is_some_and(|host| {
        host.parse::<cid::Cid>()
            .is_ok_and(|cid| cid.to_string() == host)
    })
}

/// A file name fit to show and to suggest when saving: no path separators,
/// control characters or leading dots, at most 200 UTF-8 bytes, cut on a
/// character boundary before the extension. It is only a title and default
/// name; it never decides the type or the app.
pub fn shared_file_display_name(raw: &str) -> Option<String> {
    if raw.contains(['/', '\\']) {
        return None;
    }
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let name = cleaned
        .trim_start_matches(|ch: char| ch == '.' || ch.is_whitespace())
        .trim_end();
    if name.len() <= SHARED_FILE_NAME_MAX_BYTES {
        return (!name.is_empty()).then(|| name.to_string());
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= SHARED_FILE_EXTENSION_MAX_BYTES => {
            name.split_at(dot)
        }
        _ => (name, ""),
    };
    let budget = SHARED_FILE_NAME_MAX_BYTES - extension.len();
    let end = stem
        .char_indices()
        .map(|(index, ch)| index + ch.len_utf8())
        .take_while(|end| *end <= budget)
        .last()
        .unwrap_or(0);
    let stem = stem[..end].trim_end_matches(|ch: char| ch == '.' || ch.is_whitespace());
    (!stem.is_empty()).then(|| format!("{stem}{extension}"))
}

/// The file name a Chat file post states (`name · size · elastos://<cid>`),
/// when the whole message is that post and its link is `uri`.
pub fn shared_file_post_name(text: &str, uri: &str) -> Option<String> {
    let mut parts = text.rsplitn(3, " · ");
    if parts.next()? != uri {
        return None;
    }
    let size = parts.next()?;
    let stated_size = match size.strip_suffix(" bytes") {
        Some(bytes) => !bytes.is_empty() && bytes.bytes().all(|byte| byte.is_ascii_digit()),
        None => size.split_once(' ').is_some_and(|(number, unit)| {
            ["B", "KB", "MB", "GB", "TB"].contains(&unit)
                && number.parse::<f64>().is_ok_and(f64::is_finite)
        }),
    };
    if !stated_size {
        return None;
    }
    shared_file_display_name(parts.next()?)
}

pub fn is_bare_profile_did(text: &str) -> bool {
    text.strip_prefix("did:key:z").is_some_and(|key| {
        !key.is_empty()
            && key.bytes().all(|byte| {
                b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".contains(&byte)
            })
    })
}

/// The runs of a message. Somebody's ID that stands alone is a link too; with
/// a path, with punctuation at it or inside a word it stays plain text.
pub fn split_text_links(text: &str) -> Vec<TextSegment<'_>> {
    let mut segments = Vec::new();
    for segment in split_address_links(text) {
        let TextSegment::Text(plain) = segment else {
            segments.push(segment);
            continue;
        };
        let mut offset = 0;
        let mut plain_start = 0;
        for run in plain.split_inclusive(char::is_whitespace) {
            let token = run.trim_end();
            if is_bare_profile_did(token) {
                if plain_start < offset {
                    segments.push(TextSegment::Text(&plain[plain_start..offset]));
                }
                segments.push(TextSegment::Link(token));
                plain_start = offset + token.len();
            }
            offset += run.len();
        }
        if plain_start < plain.len() {
            segments.push(TextSegment::Text(&plain[plain_start..]));
        }
    }
    segments
}

/// Splits message text into plain runs, web addresses and canonical CID links.
/// An address runs to the next whitespace or full-width (CJK) punctuation,
/// minus trailing sentence punctuation, quotes and unbalanced closing
/// brackets. Nothing else (a bare `example.com`) is a link. The address is
/// sent unchanged; the Runtime checks it.
fn split_address_links(text: &str) -> Vec<TextSegment<'_>> {
    let mut segments = Vec::new();
    let mut plain_start = 0;
    let mut cursor = 0;
    while let Some((start, scheme_len)) = next_web_scheme(text, cursor) {
        let rest = &text[start..];
        let run_end = start + rest.find(ends_link_run).unwrap_or(rest.len());
        let end = start + trim_link_end(&text[start..run_end]).len();
        if end > start + scheme_len
            && (scheme_len != "elastos://".len()
                || (is_shared_file_uri(&text[start..end])
                    && !text[start + scheme_len..run_end].contains(['/', '?', '#'])))
        {
            if plain_start < start {
                segments.push(TextSegment::Text(&text[plain_start..start]));
            }
            segments.push(TextSegment::Link(&text[start..end]));
            plain_start = end;
            cursor = end;
        } else {
            cursor = start + scheme_len;
        }
    }
    if plain_start < text.len() {
        segments.push(TextSegment::Text(&text[plain_start..]));
    }
    segments
}

/// The next web or shared-file scheme at or after `from` that
/// does not continue an ASCII word, with the scheme's length. CJK text needs
/// no space before an address.
fn next_web_scheme(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    (from..bytes.len()).find_map(|index| {
        if !text.is_char_boundary(index)
            || text[..index]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_ascii_alphanumeric())
        {
            return None;
        }
        ["https://", "http://", "elastos://"]
            .into_iter()
            .find_map(|scheme| {
                bytes
                    .get(index..index + scheme.len())
                    .filter(|candidate| candidate.eq_ignore_ascii_case(scheme.as_bytes()))
                    .map(|_| (index, scheme.len()))
            })
    })
}

/// Whitespace (including the full-width space) and full-width punctuation end
/// an address, so CJK prose around it stays text.
fn ends_link_run(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '。' | '、'
                | '，'
                | '．'
                | '：'
                | '；'
                | '！'
                | '？'
                | '）'
                | '」'
                | '』'
                | '】'
                | '〉'
                | '》'
        )
}

fn trim_link_end(candidate: &str) -> &str {
    const CLOSERS: [char; 4] = [')', ']', '}', '>'];
    const OPENERS: [char; 4] = ['(', '[', '{', '<'];
    // Count once; only closers are trimmed, so only their counts change.
    let openers = OPENERS.map(|opener| candidate.matches(opener).count());
    let mut closers = CLOSERS.map(|closer| candidate.matches(closer).count());
    let mut link = candidate;
    while let Some(last) = link.chars().next_back() {
        if let Some(pair) = CLOSERS.iter().position(|closer| *closer == last) {
            if openers[pair] >= closers[pair] {
                break;
            }
            closers[pair] -= 1;
        } else if !matches!(
            last,
            '.' | ',' | ';' | ':' | '!' | '?' | '"' | '\'' | '\u{2019}' | '\u{201D}' | '\u{BB}'
        ) {
            break;
        }
        link = &link[..link.len() - last.len_utf8()];
    }
    link
}

pub fn format_bytes(size_bytes: u64) -> String {
    let mut scale = 1_u128;
    let mut unit = 0;
    let units = ["B", "KB", "MB", "GB", "TB"];
    while unit < units.len() - 1
        && (if unit == 0 {
            size_bytes as u128 >= scale * 1000
        } else {
            (size_bytes as u128 * 10 + scale / 2) / scale >= 10_000
        })
    {
        scale *= 1000;
        unit += 1;
    }
    if unit == 0 {
        format!("{size_bytes} B")
    } else if unit == 3 {
        let hundredths = (size_bytes as u128 * 100 + scale / 2) / scale;
        format!("{}.{:02} GB", hundredths / 100, hundredths % 100)
    } else {
        let tenths = (size_bytes as u128 * 10 + scale / 2) / scale;
        format!("{}.{} {}", tenths / 10, tenths % 10, units[unit])
    }
}

/// "3.6 MB", and nothing for a size that Home does not know.
pub fn size_words(size: Option<u64>) -> String {
    size.map(format_bytes).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_that_stands_alone_is_a_link() {
        use TextSegment::{Link, Text};
        let did = "did:key:z6Mka1b2c3";
        let text = format!("My DID {did}\nmessage me");
        assert_eq!(
            split_text_links(&text),
            [Text("My DID "), Link(did), Text("\nmessage me")]
        );
        for plain in [
            "did:key:z",
            "did:key:z0OIl",
            "DID:key:z6Mka1b2c3",
            "xdid:key:z6Mka1b2c3",
            "did:key:z6Mka1b2c3/path",
            "did:key:z6Mka1b2c3?x=1",
            "did:key:z6Mka1b2c3#key",
            "(did:key:z6Mka1b2c3)",
            "did:key:z6Mka1b2c3,",
            "<did:key:z6Mka1b2c3>",
        ] {
            assert_eq!(split_text_links(plain), [Text(plain)], "{plain}");
        }
    }

    #[test]
    fn text_web_addresses_split_into_links() {
        use TextSegment::{Link, Text};
        let cases: &[(&str, &[TextSegment])] = &[
            ("", &[]),
            ("no links here", &[Text("no links here")]),
            ("https://a.example", &[Link("https://a.example")]),
            (
                "see https://a.example/x?y=1#z.",
                &[Text("see "), Link("https://a.example/x?y=1#z"), Text(".")],
            ),
            (
                "end http://a.example/!?;:,",
                &[Text("end "), Link("http://a.example/"), Text("!?;:,")],
            ),
            (
                "(see https://en.wikipedia.org/wiki/Rust_(language))",
                &[
                    Text("(see "),
                    Link("https://en.wikipedia.org/wiki/Rust_(language)"),
                    Text(")"),
                ],
            ),
            (
                "[https://a.example/] {https://b.example} <https://c.example>",
                &[
                    Text("["),
                    Link("https://a.example/"),
                    Text("] {"),
                    Link("https://b.example"),
                    Text("} <"),
                    Link("https://c.example"),
                    Text(">"),
                ],
            ),
            (
                "\"https://a.example\" 'https://b.example' «https://c.example» “https://d.example”",
                &[
                    Text("\""),
                    Link("https://a.example"),
                    Text("\" '"),
                    Link("https://b.example"),
                    Text("' «"),
                    Link("https://c.example"),
                    Text("» “"),
                    Link("https://d.example"),
                    Text("”"),
                ],
            ),
            (
                "héllo 🌍 https://exämple.example/päth 日本語",
                &[
                    Text("héllo 🌍 "),
                    Link("https://exämple.example/päth"),
                    Text(" 日本語"),
                ],
            ),
            (
                "HTTPS://A.EXAMPLE\nhttp://b.example",
                &[Link("HTTPS://A.EXAMPLE"), Text("\n"), Link("http://b.example")],
            ),
            (
                "example.com www.example.com ftp://a.example javascript:alert(1) xhttps://a.example https:// http://. https:example",
                &[Text("example.com www.example.com ftp://a.example javascript:alert(1) xhttps://a.example https:// http://. https:example")],
            ),
            (
                // Markup stays text; the address is sent as typed and the
                // Runtime decides whether it is valid.
                "<b>https://a.example/<script>alert(1)</script></b>",
                &[
                    Text("<b>"),
                    Link("https://a.example/<script>alert(1)</script></b>"),
                ],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(&split_text_links(text), expected, "{text:?}");
            let joined: String = split_text_links(text)
                .iter()
                .map(|segment| match segment {
                    Text(part) | Link(part) => *part,
                })
                .collect();
            assert_eq!(&joined, text, "segments keep every character");
        }
        // Many unmatched closers trim in one linear pass.
        let url = "https://a.example/x_(y)";
        let text = format!("{url}{}", ")".repeat(100_000));
        assert_eq!(
            split_text_links(&text),
            [Link(url), Text(&text[url.len()..])]
        );
    }
    #[test]
    fn shared_file_links_require_a_canonical_bare_cid() {
        use TextSegment::{Link, Text};
        let v0 = "QmYwAPJzv5CZsnAzt8auVZRnGiRAzrxksBuP5xT9H6hQ6D";
        let v1 = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
        for cid in [v0, v1] {
            let uri = format!("elastos://{cid}");
            assert_eq!(split_text_links(&uri), vec![Link(&uri)]);
            let prose = format!("See ({uri}).");
            assert_eq!(
                split_text_links(&prose),
                vec![Text("See ("), Link(&uri), Text(").")]
            );
            for suffix in ["/", "/a", "?x", "#fragment"] {
                let invalid = format!("{uri}{suffix}");
                assert_eq!(split_text_links(&invalid), vec![Text(&invalid)]);
            }
        }
        for invalid in [
            "elastos://peer/invite?token=x".to_string(),
            "elastos://invalid".to_string(),
            format!("elastos://{}", v1.to_uppercase()),
            format!("ELASTOS://{v1}"),
            format!("elastos://{}", &v0[..45]),
            "elastos://bafyb".to_string(),
            format!("elastos:// {v1}"),
            format!("elastos://{} {}", &v1[..20], &v1[20..]),
        ] {
            assert_eq!(
                split_text_links(&invalid),
                vec![Text(&invalid)],
                "{invalid}"
            );
        }
    }
    #[test]
    fn cjk_text_around_web_addresses_stays_text() {
        use TextSegment::{Link, Text};
        let cases: &[(&str, &[TextSegment])] = &[
            (
                "詳細はhttps://example.com/ を見て",
                &[
                    Text("詳細は"),
                    Link("https://example.com/"),
                    Text(" を見て"),
                ],
            ),
            (
                "https://example.com/a。次は",
                &[Link("https://example.com/a"), Text("。次は")],
            ),
            (
                "見て：https://a.example/x、https://b.example！",
                &[
                    Text("見て："),
                    Link("https://a.example/x"),
                    Text("、"),
                    Link("https://b.example"),
                    Text("！"),
                ],
            ),
            (
                "「https://a.example/p」と『https://b.example』（https://c.example）",
                &[
                    Text("「"),
                    Link("https://a.example/p"),
                    Text("」と『"),
                    Link("https://b.example"),
                    Text("』（"),
                    Link("https://c.example"),
                    Text("）"),
                ],
            ),
            (
                "https://a.example/x\u{3000}次，https://b.example．【https://c.example】",
                &[
                    Link("https://a.example/x"),
                    Text("\u{3000}次，"),
                    Link("https://b.example"),
                    Text("．【"),
                    Link("https://c.example"),
                    Text("】"),
                ],
            ),
            // Only an ASCII letter or digit right before the scheme blocks it.
            (
                "abchttps://a.example 9https://b.example",
                &[Text("abchttps://a.example 9https://b.example")],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(&split_text_links(text), expected, "{text:?}");
        }
    }
    #[test]
    fn shared_file_names_are_cleaned_and_bounded() {
        let uri = "elastos://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
        assert_eq!(
            shared_file_post_name(&format!("omp-test-note.txt · 35 bytes · {uri}"), uri),
            Some("omp-test-note.txt".to_string())
        );
        assert_eq!(
            shared_file_post_name(&format!("a · b.txt · 2.5 KB · {uri}"), uri),
            Some("a · b.txt".to_string())
        );
        assert_eq!(
            shared_file_display_name("..hidden\u{7}.txt"),
            Some("hidden.txt".to_string())
        );
        // At most 200 UTF-8 bytes, cut on a character boundary before the
        // extension; the same cases as scripts/documents-entrypaths.test.mjs.
        let wide = |count: usize| "中".repeat(count);
        for (raw, expected) in [
            ("n".repeat(300), "n".repeat(200)),
            (format!("{}.txt", wide(80)), format!("{}.txt", wide(65))),
            (format!("{}.txt", wide(66)), format!("{}.txt", wide(65))),
            (format!("{}.txt", wide(65)), format!("{}.txt", wide(65))),
            (
                format!("{}.txt", "a".repeat(196)),
                format!("{}.txt", "a".repeat(196)),
            ),
            (
                format!("{}.txt", "a".repeat(197)),
                format!("{}.txt", "a".repeat(196)),
            ),
            (wide(300), wide(66)),
            (
                format!("{}.{}", "a".repeat(190), "b".repeat(20)),
                format!("{}.{}", "a".repeat(190), "b".repeat(9)),
            ),
            (
                format!("{}.md", "😀".repeat(60)),
                format!("{}.md", "😀".repeat(49)),
            ),
            (format!("{}.pdf.txt", wide(65)), format!("{}.txt", wide(65))),
            (
                format!("{} {}.txt", "a".repeat(195), wide(10)),
                format!("{}.txt", "a".repeat(195)),
            ),
        ] {
            let name = shared_file_display_name(&raw).unwrap();
            assert!(name.len() <= 200, "{raw}");
            assert_eq!(name, expected, "{raw}");
        }
        assert_eq!(shared_file_display_name(" \u{1b} "), None);
        assert_eq!(shared_file_display_name("dir/x.txt"), None);
    }
    #[test]
    fn sizes_are_the_ones_of_library_and_home() {
        let cases: Vec<(u64, String)> =
            serde_json::from_str(include_str!("../../../_shared/byte-format-cases.json")).unwrap();
        for (bytes, words) in cases {
            assert_eq!(format_bytes(bytes), words);
        }
    }

    #[test]
    fn a_file_post_names_its_file_and_nothing_else_does() {
        let uri = "elastos://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
        for post in [
            uri.to_string(),
            format!("../report.pdf · 30 bytes · {uri}"),
            format!("a\\b.txt · 30 bytes · {uri}"),
            format!("report.pdf · unknown · {uri}"),
            format!("report.pdf · 30 bytes · {uri} more"),
            format!("..... · 30 bytes · {uri}"),
        ] {
            assert_eq!(shared_file_post_name(&post, uri), None, "{post}");
        }
    }
}
