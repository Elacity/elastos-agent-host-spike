//! What a direct message carries beside its text: when it was written, which
//! message it answers, and photos and files.
//!
//! A plain message keeps the exact form that every released Home reads. The
//! other fields are left out while they are empty, and Home asks the friend's
//! Home first whether it takes them (`waiting`).

use super::*;

pub(crate) const MAX_FILES_IN_MESSAGE: usize = 10;
/// The largest file a chat takes, like the largest file in Library.
pub(crate) const MAX_FILE_BYTES: u64 = 100_000_000;
const MAX_FILE_NAME_CHARS: usize = 180;
pub(crate) const ANY_FILE: &str = "application/octet-stream";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectMessageContent {
    pub(crate) request_id: String,
    pub(crate) text: String,
    /// When the person wrote it, in an envelope that Home made later than that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) written_at: Option<u64>,
    /// Where such a message stands in the friend's chat, if that is later than
    /// `written_at`: behind what the person wrote before it and an older Home
    /// got under a later time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) place: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reply_to: Option<DirectReply>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) files: Vec<DirectFile>,
}

/// The message that this one answers. It carries no words of it: each Home
/// shows them from its own copy, so nobody can put words into the other's mouth.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectReply {
    pub(crate) request_id: String,
    /// Whether whoever answers wrote that message too.
    pub(crate) own: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectFile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) media_type: String,
    pub(crate) size: u64,
    pub(crate) sha256: String,
}

impl DirectMessageContent {
    /// The checked content of one envelope.
    pub(crate) fn of(message: &CollaborationMessage) -> anyhow::Result<Self> {
        let content: Self = serde_json::from_value(message.payload.clone())
            .context("invalid direct message payload")?;
        content.check_stored()?;
        if content.written_at.max(content.place) > Some(message.created_at) {
            anyhow::bail!("direct message was written after its envelope");
        }
        Ok(content)
    }

    /// Where the message stands in the chat of whoever received it.
    pub(crate) fn stands_at(&self, created_at: u64) -> u64 {
        self.place.or(self.written_at).unwrap_or(created_at)
    }

    pub(crate) fn check(&self) -> anyhow::Result<()> {
        self.check_stored()?;
        self.require_text_or_file()
    }

    pub(super) fn require_text_or_file(&self) -> anyhow::Result<()> {
        if self.files.is_empty() && self.text.trim().is_empty() {
            anyhow::bail!("a direct message needs text or a file");
        }
        Ok(())
    }

    // Earlier Homes stored whitespace alone. Keep those envelopes readable.
    fn check_stored(&self) -> anyhow::Result<()> {
        validate_id(&self.request_id, "direct message request_id")?;
        if self.text.len() > MAX_DIRECT_MESSAGE_TEXT_BYTES
            || (self.text.is_empty() && self.files.is_empty())
        {
            anyhow::bail!("direct message text has an invalid byte length");
        }
        if let Some(reply) = &self.reply_to {
            validate_id(&reply.request_id, "direct message reply")?;
        }
        let written_at = self.written_at;
        if (self.place).is_some_and(|place| written_at.is_none_or(|at| place <= at)) {
            anyhow::bail!("direct message has a place that is not after its writing");
        }
        if self.files.len() > MAX_FILES_IN_MESSAGE {
            anyhow::bail!("direct message has too many files");
        }
        for (index, file) in self.files.iter().enumerate() {
            file.check()?;
            if self.files[..index].iter().any(|other| other.id == file.id) {
                anyhow::bail!("direct message names a file twice");
            }
        }
        Ok(())
    }

    /// Whether only a Home that knows these fields takes the message.
    pub(crate) fn needs_newer_home(&self) -> bool {
        self.written_at.is_some() || self.reply_to.is_some() || !self.files.is_empty()
    }

    /// Whether both say the same, whatever envelope they came in. A Home that
    /// is older gets the same message without the fields it does not know.
    pub(crate) fn says_the_same(&self, other: &Self) -> bool {
        self.request_id == other.request_id && self.text == other.text && self.files == other.files
    }

    /// Words for a list, also when the message is only a photo or a file.
    pub(crate) fn shown_text(&self) -> String {
        if !self.text.trim().is_empty() {
            return self.text.clone();
        }
        let photos = self.files.iter().filter(|file| file.is_photo()).count();
        match self.files.as_slice() {
            [] => "Blank message".to_string(),
            [file] if file.is_photo() => "Photo".to_string(),
            [file] => file.shown_name(),
            files if photos == files.len() => format!("{photos} photos"),
            files => format!("{} files", files.len()),
        }
    }
}

impl DirectFile {
    pub(super) fn check(&self) -> anyhow::Result<()> {
        if !is_file_id(&self.id)
            || !is_hex(&self.sha256, 64)
            || self.size == 0
            || self.size > MAX_FILE_BYTES
            || self.name.is_empty()
            || self.name.chars().count() > MAX_FILE_NAME_CHARS
            || !(self.media_type == ANY_FILE || is_photo_type(&self.media_type))
        {
            anyhow::bail!("direct message names an invalid file");
        }
        Ok(())
    }

    pub(crate) fn is_photo(&self) -> bool {
        is_photo_type(&self.media_type)
    }

    /// The name as a person may see it, whoever chose it.
    pub(crate) fn shown_name(&self) -> String {
        file_name(&self.name)
    }
}

pub(crate) fn is_file_id(id: &str) -> bool {
    is_hex(id, 32)
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// A plain file name: one line, no folders, and no sign that turns the writing
/// around and so hides the real ending. The ending stays when it is too long.
pub(crate) fn file_name(given: &str) -> String {
    let turns = |ch: char| {
        matches!(ch, '\u{200e}' | '\u{200f}' | '\u{061c}')
            || ('\u{202a}'..='\u{202e}').contains(&ch)
            || ('\u{2066}'..='\u{2069}').contains(&ch)
    };
    let last = given.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|ch| !turns(*ch))
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let name = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.trim_start_matches('.');
    if name.is_empty() {
        return "file".to_string();
    }
    let length = name.chars().count();
    if length <= MAX_FILE_NAME_CHARS {
        return name.to_string();
    }
    let ending = name
        .rfind('.')
        .map(|dot| &name[dot..])
        .filter(|ending| ending.chars().count() <= 12)
        .unwrap_or_default();
    let kept = MAX_FILE_NAME_CHARS - ending.chars().count() - 1;
    let start: String = name.chars().take(kept).collect();
    format!("{start}…{ending}")
}

pub(crate) fn is_photo_type(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/avif"
    )
}

/// The kinds of photo that every browser shows, told by the first bytes and
/// never by a name. Everything else is a file to save.
pub(crate) fn media_type_of(start: &[u8]) -> &'static str {
    if start.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if start.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if start.starts_with(b"GIF87a") || start.starts_with(b"GIF89a") {
        "image/gif"
    } else if start.len() >= 12 && start.starts_with(b"RIFF") && &start[8..12] == b"WEBP" {
        "image/webp"
    } else if start.len() >= 12 && matches!(&start[4..12], b"ftypavif" | b"ftypavis") {
        "image/avif"
    } else {
        ANY_FILE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, media_type: &str) -> DirectFile {
        DirectFile {
            id: "a".repeat(32),
            name: name.to_string(),
            media_type: media_type.to_string(),
            size: 10,
            sha256: "b".repeat(64),
        }
    }

    #[test]
    fn a_plain_message_keeps_the_form_that_released_homes_read() {
        let content = DirectMessageContent {
            request_id: "chat-message:1".into(),
            text: "hello".into(),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&content).unwrap(),
            serde_json::json!({"request_id": "chat-message:1", "text": "hello"})
        );
        assert!(!content.needs_newer_home());
    }

    #[test]
    fn whitespace_alone_cannot_be_sent_as_a_direct_message() {
        let mut content = DirectMessageContent {
            request_id: "chat-message:1".into(),
            text: " \t\n\u{2003}".into(),
            ..Default::default()
        };
        assert!(content.check().is_err());
        content.files.push(file("lease.pdf", ANY_FILE));
        content.check().unwrap();
        assert_eq!(content.shown_text(), "lease.pdf");
    }

    #[test]
    fn a_stored_whitespace_message_has_a_visible_line() {
        let content = DirectMessageContent {
            request_id: "chat-message:1".into(),
            text: " ".into(),
            ..Default::default()
        };
        content.check_stored().unwrap();
        assert!(content.require_text_or_file().is_err());
        assert!(!content.shown_text().trim().is_empty());
        assert_eq!(content.shown_text(), "Blank message");
        assert_eq!(content.text, " ");
    }

    #[test]
    fn a_plain_send_needs_more_than_whitespace() {
        let send = |text| validate_direct_send_request("chat-message:1", "chat:1", text);
        assert_eq!(send(" "), Err(DirectApiError::InvalidRequest));
        assert_eq!(send(" hello "), Ok(()));
    }

    #[test]
    fn a_message_without_words_needs_a_file_and_gets_words_for_the_list() {
        let mut content = DirectMessageContent {
            request_id: "chat-message:1".into(),
            ..Default::default()
        };
        assert!(content.check().is_err());
        content.files.push(file("beach.jpg", "image/jpeg"));
        content.check().unwrap();
        assert!(content.needs_newer_home());
        assert_eq!(content.shown_text(), "Photo");
        content.files[0] = file("lease.pdf", ANY_FILE);
        assert_eq!(content.shown_text(), "lease.pdf");
        content.files.push(file("lease.pdf", ANY_FILE));
        assert!(content.check().is_err(), "the same file twice");
        content.files[1].id = "c".repeat(32);
        assert_eq!(content.shown_text(), "2 files");
        content.text = "Here they are".into();
        assert_eq!(content.shown_text(), "Here they are");
    }

    /// Without a time of writing a place would go into the file that the version
    /// before reads.
    #[test]
    fn a_place_belongs_to_a_time_of_writing_before_it() {
        let content = |written_at, place| DirectMessageContent {
            request_id: "chat-message:1".into(),
            text: "hello".into(),
            written_at,
            place,
            ..Default::default()
        };
        for wrong in [(None, Some(5)), (Some(5), Some(5)), (Some(6), Some(5))] {
            assert!(content(wrong.0, wrong.1).check().is_err(), "{wrong:?}");
        }
        for (written_at, place, stands_at) in
            [(None, None, 9), (Some(5), None, 5), (Some(5), Some(6), 6)]
        {
            let content = content(written_at, place);
            content.check().unwrap();
            assert_eq!(content.stands_at(9), stands_at);
        }
    }

    #[test]
    fn a_file_is_named_exactly_or_refused() {
        let refused = |change: fn(&mut DirectFile)| {
            let mut wrong = file("a.jpg", "image/jpeg");
            change(&mut wrong);
            assert!(wrong.check().is_err(), "{wrong:?}");
        };
        file("a.jpg", "image/jpeg").check().unwrap();
        refused(|file| file.id = "../../x".into());
        refused(|file| file.id = "A".repeat(32));
        refused(|file| file.sha256 = "b".repeat(63));
        refused(|file| file.size = 0);
        refused(|file| file.size = MAX_FILE_BYTES + 1);
        refused(|file| file.name = String::new());
        refused(|file| file.media_type = "text/html".into());
        refused(|file| file.media_type = "image/svg+xml".into());
    }

    #[test]
    fn a_name_from_outside_is_one_plain_line_that_shows_its_real_ending() {
        assert_eq!(file_name("../../etc/pass\nwd"), "pass wd");
        assert_eq!(file_name("holiday\u{202e}gpj.exe"), "holidaygpj.exe");
        assert_eq!(file_name("  "), "file");
        assert_eq!(file_name("..."), "file");
        let long = file_name(&format!("{}.jpeg", "x".repeat(400)));
        assert_eq!(long.chars().count(), MAX_FILE_NAME_CHARS);
        assert!(long.ends_with("….jpeg"));
    }

    #[test]
    fn a_photo_is_known_by_its_bytes() {
        assert_eq!(media_type_of(&[0xff, 0xd8, 0xff, 0xe0]), "image/jpeg");
        assert_eq!(media_type_of(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp");
        assert_eq!(media_type_of(b"\0\0\0\x1cftypavif"), "image/avif");
        assert_eq!(media_type_of(b"\0\0\0\x1cftypheic"), ANY_FILE);
        assert_eq!(media_type_of(b"<svg xmlns='...'>"), ANY_FILE);
        assert_eq!(media_type_of(b""), ANY_FILE);
    }
}
