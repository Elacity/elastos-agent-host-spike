//! Pictures as people have them, and as somebody would forge them.

use elastos_frame_rules::{picture_measures_ok, picture_size};

// Real files of 24 by 30 pixels, drawn by Chromium 147.
const PNG: &[u8] = include_bytes!("pictures/small.png");
const JPEG: &[u8] = include_bytes!("pictures/small.jpg");
const WEBP: &[u8] = include_bytes!("pictures/small.webp");
const LOSSLESS: &[u8] = include_bytes!("pictures/lossless.webp");

/// The file with `new` in place of the one `old` it holds.
fn with(file: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    let found: Vec<usize> = (0..file.len())
        .filter(|at| file[*at..].starts_with(old))
        .collect();
    assert_eq!(found.len(), 1, "{old:?}");
    [&file[..found[0]], new, &file[found[0] + old.len()..]].concat()
}

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    [kind, &(data.len() as u32).to_le_bytes(), data].concat()
}

fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body = [&b"WEBP"[..], &chunks.concat()].concat();
    [&b"RIFF"[..], &(body.len() as u32).to_le_bytes(), &body].concat()
}

fn lossy(width: u16, height: u16) -> Vec<u8> {
    let size = [width.to_le_bytes(), height.to_le_bytes()].concat();
    chunk(b"VP8 ", &[&[0, 0, 0, 0x9D, 1, 0x2A], &size[..]].concat())
}

#[test]
fn a_real_file_of_each_format_is_measured_and_never_past_its_end() {
    for file in [PNG, JPEG, WEBP, LOSSLESS] {
        assert_eq!(picture_size(file), Some((24, 30)));
        assert!(picture_measures_ok(file));
        for end in 0..file.len() {
            // Cut off, it has the true size or none.
            assert!(picture_size(&file[..end]).is_none_or(|size| size == (24, 30)));
        }
        for at in 0..file.len() {
            let mut broken = file.to_vec();
            broken[at] ^= 0xFF;
            let _ = picture_size(&broken);
        }
    }
    for cut in [&PNG[..30], &JPEG[..200], &WEBP[..200], &LOSSLESS[..200]] {
        assert!(!picture_measures_ok(cut), "a header that is cut off");
    }
    assert_eq!(picture_size(&riff(&[lossy(24, 30)])), Some((24, 30)));
    for other in [
        &b"RIFF\xFF\xFF\xFF\xFFWEBP"[..],
        b"<svg/>",
        b"GIF89a\x18\0\x1e\0",
        b"",
    ] {
        assert!(!picture_measures_ok(other));
    }
}

#[test]
fn a_picture_that_claims_too_much_is_refused() {
    let png = |width: u32, height: u32| {
        let size = [width.to_be_bytes(), height.to_be_bytes()].concat();
        with(PNG, &[0, 0, 0, 24, 0, 0, 0, 30], &size)
    };
    assert!(picture_measures_ok(&png(2048, 2048)));
    assert!(!picture_measures_ok(&png(2049, 1)));
    assert!(!picture_measures_ok(&png(1, 2049)));
    assert!(!picture_measures_ok(&png(u32::MAX, u32::MAX)));
    assert!(!picture_measures_ok(&png(0, 30)));
    let jpeg = with(JPEG, &[0, 30, 0, 24], &[0xFF; 4]);
    assert_eq!(picture_size(&jpeg), Some((65535, 65535)));
    assert!(!picture_measures_ok(&jpeg));
    assert!(!picture_measures_ok(&riff(&[lossy(16383, 16383)])));
}

#[test]
fn a_picture_that_names_two_sizes_or_moves_is_refused() {
    // PNG: the first chunk once more, and the mark of a moving picture.
    let first = &PNG[8..33];
    for extra in [first, b"\0\0\0\0acTL\0\0\0\0"] {
        let two = [&PNG[..33], extra, &PNG[33..]].concat();
        assert_eq!(picture_size(&two), None);
    }
    // JPEG: its size once more, before the data and after it.
    let at = (0..JPEG.len())
        .find(|at| JPEG[*at..].starts_with(&[0xFF, 0xC0]))
        .unwrap();
    let frame = &JPEG[at..at + 19];
    let last = JPEG.len() - 2;
    assert_eq!(JPEG[last..], [0xFF, 0xD9]);
    for place in [at, last] {
        let two = [&JPEG[..place], frame, &JPEG[place..]].concat();
        assert_eq!(picture_size(&two), None);
    }
    // WebP: another canvas than its picture, two pictures, and a moving one.
    let canvas = chunk(b"VP8X", &[0, 0, 0, 0, 23, 0, 0, 29, 0, 0]);
    assert!(picture_size(&riff(&[canvas.clone(), lossy(24, 30)])).is_some());
    for bad in [
        vec![canvas.clone(), lossy(2000, 30)],
        vec![canvas.clone(), lossy(24, 30), lossy(24, 30)],
        vec![canvas.clone(), canvas.clone(), lossy(24, 30)],
        vec![canvas.clone(), chunk(b"ANIM", &[0; 6]), lossy(24, 30)],
        vec![canvas],
    ] {
        assert_eq!(picture_size(&riff(&bad)), None);
    }
}
