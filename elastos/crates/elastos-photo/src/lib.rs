//! Small pictures of photos, and what a photo's own file says about it.
//!
//! JPEG, PNG, GIF and WebP are read here. An iPhone's HEIC is only looked at:
//! how large it is, which way up it stands and when it was taken. Its picture
//! needs the computer's own reader.
//!
//! A file is somebody else's bytes. Every length in it is checked before it is
//! used, no size it claims is believed without a limit, and a file that ends
//! too early still shows the part that is there.
#![forbid(unsafe_code)]

mod exif;
mod gif;
mod heif;
mod jpeg;
mod jpeg_out;
mod png;
mod shrink;
mod webp;
mod when;

pub use shrink::Fit;
pub use when::{month_of, time_in_name};

/// The most points a file may claim. Four times the largest camera of today.
pub const MOST_POINTS: u64 = 400_000_000;
/// The most points that are ever held in memory as a whole picture.
const MOST_HELD_POINTS: u64 = 64_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Png,
    Gif,
    Webp,
    Heic,
}

impl Kind {
    /// What the first bytes say. The name of a file says nothing here.
    pub fn of(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\xFF\xD8\xFF") {
            Some(Self::Jpeg)
        } else if bytes.starts_with(png::SIGN) {
            Some(Self::Png)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some(Self::Webp)
        } else {
            heif::is_heic(bytes).then_some(Self::Heic)
        }
    }

    pub fn media_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Heic => "image/heic",
        }
    }
}

/// What the file says about its photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub kind: Kind,
    /// As a person sees it, after the camera's turn.
    pub width: u32,
    pub height: u32,
    /// The camera's clock when the photo was taken: seconds since 1970, as if
    /// that clock had shown the time of Greenwich.
    pub taken: Option<i64>,
    /// Whether [`turned`] can turn it without touching a point of the picture.
    pub can_turn: bool,
}

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unshown {
    /// The file begins like a photo and cannot be followed.
    Damaged,
    /// A kind of file, or a rare variant, that is not read here.
    OtherKind,
    /// It claims more points than a photo has.
    TooLarge,
}

/// A small picture, the right way up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Three bytes for each point: red, green, blue.
    pub rgb: Vec<u8>,
    /// `false` when the file ended early or a part of it could not be read.
    pub whole: bool,
    /// The file's own table of colours, when it is short.
    pub colours: Option<Vec<u8>>,
}

impl Picture {
    /// The picture as a JPEG file. `quality` runs from 1 to 100.
    pub fn to_jpeg(&self, quality: u8) -> Vec<u8> {
        jpeg_out::write(self, quality)
    }

    /// Points that a reader of the computer made. `None` when they do not
    /// fill the size.
    pub fn from_rgb(width: usize, height: usize, rgb: Vec<u8>) -> Option<Self> {
        let need = width.checked_mul(height)?.checked_mul(3)?;
        (need > 0 && rgb.len() == need && width.max(height) <= 65_500).then_some(Self {
            width,
            height,
            rgb,
            whole: true,
            colours: None,
        })
    }
}

/// Reads the file's head, without unpacking a point.
pub fn look(bytes: &[u8]) -> Result<Facts, Unshown> {
    let kind = Kind::of(bytes).ok_or(Unshown::OtherKind)?;
    let head = match kind {
        Kind::Jpeg => jpeg::head(bytes),
        Kind::Png => png::head(bytes),
        Kind::Gif => gif::head(bytes),
        Kind::Webp => webp::head(bytes),
        Kind::Heic => heif::head(bytes),
    }?;
    if head.width == 0 || head.height == 0 {
        return Err(Unshown::Damaged);
    }
    if u64::from(head.width) * u64::from(head.height) > MOST_POINTS {
        return Err(Unshown::TooLarge);
    }
    let (width, height) = match head.turn {
        5..=8 => (head.height, head.width),
        _ => (head.width, head.height),
    };
    Ok(Facts {
        kind,
        width,
        height,
        taken: head.taken,
        can_turn: head.can_turn,
    })
}

/// What a format's own reader finds in the head. `turn` counts as EXIF does,
/// from 1 (as it lies) to 8.
struct Head {
    width: u32,
    height: u32,
    turn: u8,
    taken: Option<i64>,
    can_turn: bool,
}

/// A smaller picture of the photo, the right way up. It is never larger than
/// the photo. A HEIC is [`Unshown::OtherKind`] here.
pub fn picture(bytes: &[u8], fit: Fit) -> Result<Picture, Unshown> {
    let facts = look(bytes)?;
    let mut picture = match facts.kind {
        Kind::Jpeg => jpeg::picture(bytes, fit),
        Kind::Png => png::picture(bytes, fit),
        Kind::Gif => gif::picture(bytes, fit),
        Kind::Webp => webp::picture(bytes, fit),
        Kind::Heic => Err(Unshown::OtherKind),
    }?;
    let turn = match facts.kind {
        Kind::Jpeg => jpeg::head(bytes)?.turn,
        Kind::Png => png::head(bytes)?.turn,
        Kind::Webp => webp::head(bytes)?.turn,
        Kind::Gif | Kind::Heic => 1,
    };
    shrink::stand_up(&mut picture, turn);
    Ok(picture)
}

/// The same file, turned to the right by `quarters`. Only the note that says
/// which way up the photo stands changes: no point is packed again, so turning
/// a photo four times gives the very same file. `None` when this file has no
/// room for such a note.
pub fn turned(bytes: &[u8], quarters: u8) -> Option<Vec<u8>> {
    match Kind::of(bytes)? {
        Kind::Jpeg => jpeg::turned(bytes, quarters % 4),
        Kind::Heic => heif::turned(bytes, quarters % 4),
        Kind::Png | Kind::Gif | Kind::Webp => None,
    }
}

/// The turn after `quarters` more to the right.
fn turn_on(turn: u8, quarters: u8) -> u8 {
    const NEXT: [u8; 9] = [6, 6, 7, 8, 5, 2, 3, 4, 1];
    (0..quarters).fold(turn, |turn, _| NEXT[usize::from(turn.min(8))])
}

fn big16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn big32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn small16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn small32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// A size whose points may all be held at once.
fn held(width: u32, height: u32) -> Result<(usize, usize), Unshown> {
    if width == 0 || height == 0 {
        return Err(Unshown::Damaged);
    }
    if u64::from(width) * u64::from(height) > MOST_HELD_POINTS {
        return Err(Unshown::TooLarge);
    }
    Ok((width as usize, height as usize))
}
