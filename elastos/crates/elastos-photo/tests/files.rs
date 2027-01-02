//! Photos as other programs write them, and photos that arrive broken.

use elastos_photo::{look, picture, turned, Fit, Kind, Picture, Unshown};
use flate2::{write::ZlibEncoder, Compression};
use std::io::Write;

/// The same 64 by 48 points that every file in `tests/files` was made from.
const POINTS: &[u8] = include_bytes!("files/photo.rgb");
const SIZE: (usize, usize) = (64, 48);
const ALL: Fit = Fit {
    short: 1000,
    long: 1000,
};

macro_rules! file {
    ($name:literal) => {
        ($name, include_bytes!(concat!("files/", $name)).as_slice())
    };
}

/// How far two pictures are from each other, as the mean of all colours.
fn apart(one: &[u8], other: &[u8]) -> f64 {
    assert_eq!(one.len(), other.len());
    let sum: u64 = one
        .iter()
        .zip(other)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum();
    sum as f64 / one.len() as f64
}

fn all(bytes: &[u8]) -> Picture {
    picture(bytes, ALL).unwrap()
}

#[test]
fn photos_of_every_kind_look_like_the_photo() {
    for ((name, bytes), most) in [
        (file!("one-go.jpg"), 5.0),
        (file!("in-steps.jpg"), 5.0),
        (file!("in-steps-422.jpg"), 5.0),
        (file!("restarts.jpg"), 5.0),
        (file!("with-loss.webp"), 6.0),
        (file!("see-through.webp"), 6.0),
        (file!("without-loss.webp"), 0.0),
    ] {
        let facts = look(bytes).unwrap();
        assert_eq!((facts.width, facts.height), (64, 48), "{name}");
        let shown = all(bytes);
        assert_eq!(
            (shown.width, shown.height, shown.whole),
            (64, 48, true),
            "{name}"
        );
        let far = apart(&shown.rgb, POINTS);
        assert!(far <= most, "{name} is {far:.2} from the photo");
    }
    let grey: Vec<u8> = POINTS
        .chunks_exact(3)
        .flat_map(|p| {
            let light = 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
            [light.round() as u8; 3]
        })
        .collect();
    let far = apart(&all(file!("grey.jpg").1).rgb, &grey);
    assert!(far < 4.0, "the grey photo is {far:.2} away");
}

#[test]
fn a_smaller_picture_is_the_mean_of_the_photo() {
    // By hand: every point of the small one is 4 by 4 of the photo.
    let mean = |x: usize, y: usize, colour: usize| {
        let sum: u32 = (0..16)
            .map(|nth| (y * 4 + nth / 4) * SIZE.0 + x * 4 + nth % 4)
            .map(|at| u32::from(POINTS[at * 3 + colour]))
            .sum();
        ((f64::from(sum) / 16.0) + 0.5) as u8
    };
    let by_hand: Vec<u8> = (0..12)
        .flat_map(|y| (0..16).flat_map(move |x| (0..3).map(move |colour| mean(x, y, colour))))
        .collect();
    let fit = Fit {
        short: 12,
        long: 1000,
    };
    for ((name, bytes), most) in [
        (file!("without-loss.webp"), 0.0),
        (file!("one-go.jpg"), 3.0),
        (file!("in-steps.jpg"), 3.0),
    ] {
        let small = picture(bytes, fit).unwrap();
        assert_eq!((small.width, small.height), (16, 12), "{name}");
        let far = apart(&small.rgb, &by_hand);
        assert!(far <= most, "{name} is {far:.2} from the mean");
    }
    // An eighth of the photo: the first numbers of the blocks alone.
    let fit = Fit {
        short: 6,
        long: 1000,
    };
    let from_all = |bytes| {
        let whole = all(bytes);
        let again = Picture::from_rgb(whole.width, whole.height, whole.rgb).unwrap();
        picture(&png(8, 2, false, &again.rgb, &[]), fit)
            .unwrap()
            .rgb
    };
    for (name, bytes) in [
        file!("one-go.jpg"),
        file!("in-steps.jpg"),
        file!("restarts.jpg"),
    ] {
        let far = apart(&picture(bytes, fit).unwrap().rgb, &from_all(bytes));
        assert!(far < 2.0, "{name} is {far:.2} from its own mean");
    }
}

#[test]
fn a_small_picture_is_written_and_read_again() {
    let photo = Picture::from_rgb(64, 48, POINTS.to_vec()).unwrap();
    let written = photo.to_jpeg(90);
    assert_eq!(Kind::of(&written), Some(Kind::Jpeg));
    let far = apart(&all(&written).rgb, POINTS);
    assert!(far < 5.0, "{far:.2}");
    // A size that no block of 16 ends at, and the smallest there is.
    for (width, height) in [(17, 9), (1, 1), (3, 47)] {
        let photo = Picture::from_rgb(width, height, vec![200; width * height * 3]).unwrap();
        let shown = all(&photo.to_jpeg(75));
        assert_eq!((shown.width, shown.height), (width, height));
        assert!(shown.rgb.iter().all(|point| point.abs_diff(200) <= 2));
    }
    // Its own colours go along.
    let mut photo = photo;
    photo.colours = Some(vec![7; 500]);
    assert_eq!(all(&photo.to_jpeg(75)).colours, Some(vec![7; 500]));
    assert!(Picture::from_rgb(2, 2, vec![0; 11]).is_none());
}

/// A PNG file of the given depth and kind, out of rows that are packed already
/// or, for 8 bits, out of plain values.
fn png(depth: u8, kind: u8, in_steps: bool, values: &[u8], parts: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let (width, height) = SIZE;
    let each = match kind {
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 1,
    } * usize::from(depth.max(8) / 8);
    let steps: &[(usize, usize, usize, usize)] = match in_steps {
        true => &[
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ],
        false => &[(0, 0, 1, 1)],
    };
    let mut rows = Vec::new();
    for (left, top, across, down) in steps {
        let mut before = vec![0u8; width.div_ceil(*across) * each];
        for (nth, y) in (*top..height).step_by(*down).enumerate() {
            let row: Vec<u8> = (*left..width)
                .step_by(*across)
                .flat_map(|x| values[(y * width + x) * each..][..each].iter().copied())
                .collect();
            let row: Vec<u8> = match depth {
                8 | 16 => row,
                _ => row
                    .chunks(usize::from(8 / depth))
                    .map(|points| {
                        let packed = points
                            .iter()
                            .fold(0u32, |sum, p| sum << depth | u32::from(*p));
                        let missing = usize::from(8 / depth) - points.len();
                        (packed << (missing * usize::from(depth))) as u8
                    })
                    .collect(),
            };
            before.resize(row.len(), 0);
            // Every way to write a row down, one after the other.
            let filter = (nth % 5) as u8;
            let point = if depth >= 8 { each } else { 1 };
            rows.push(filter);
            for at in 0..row.len() {
                let left = if at >= point { row[at - point] } else { 0 };
                let corner = if at >= point { before[at - point] } else { 0 };
                let above = before[at];
                let guess = match filter {
                    0 => 0,
                    1 => left,
                    2 => above,
                    3 => ((u16::from(left) + u16::from(above)) / 2) as u8,
                    _ => {
                        let sum = i32::from(left) + i32::from(above) - i32::from(corner);
                        let far = |value: u8| (sum - i32::from(value)).abs();
                        let mut best = left;
                        for other in [above, corner] {
                            if far(other) < far(best) {
                                best = other;
                            }
                        }
                        best
                    }
                };
                rows.push(row[at].wrapping_sub(guess));
            }
            before = row;
        }
    }
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
    packed.write_all(&rows).unwrap();
    let packed = packed.finish().unwrap();
    let mut head = (width as u32).to_be_bytes().to_vec();
    head.extend((height as u32).to_be_bytes());
    head.extend([depth, kind, 0, 0, u8::from(in_steps)]);
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut part = |name: &[u8; 4], body: &[u8]| {
        file.extend((body.len() as u32).to_be_bytes());
        file.extend_from_slice(name);
        file.extend_from_slice(body);
        file.extend([0; 4]);
    };
    part(b"IHDR", &head);
    for (name, body) in parts {
        part(name, body);
    }
    let middle = packed.len() / 2;
    part(b"IDAT", &packed[..middle]);
    part(b"IDAT", &packed[middle..]);
    part(b"IEND", &[]);
    file
}

#[test]
fn a_png_of_every_kind_and_depth_is_exact() {
    let points =
        |each: fn(&[u8]) -> Vec<u8>| -> Vec<u8> { POINTS.chunks_exact(3).flat_map(each).collect() };
    for in_steps in [false, true] {
        let same = |file: Vec<u8>, want: &[u8], what: &str| {
            let shown = all(&file);
            assert!(shown.whole);
            assert_eq!(apart(&shown.rgb, want), 0.0, "{what}, in steps: {in_steps}");
        };
        same(
            png(8, 2, in_steps, POINTS, &[]),
            POINTS,
            "colours of 8 bits",
        );
        let wide = points(|p| p.iter().flat_map(|c| [*c, 77]).collect());
        same(
            png(16, 2, in_steps, &wide, &[]),
            POINTS,
            "colours of 16 bits",
        );
        let solid = points(|p| vec![p[0], p[1], p[2], 255]);
        same(png(8, 6, in_steps, &solid, &[]), POINTS, "solid colours");
        let clear = points(|p| vec![p[0], p[1], p[2], 0]);
        let white = vec![255; POINTS.len()];
        same(png(8, 6, in_steps, &clear, &[]), &white, "clear glass");
        let grey = points(|p| vec![p[1]]);
        let want = points(|p| vec![p[1]; 3]);
        same(png(8, 0, in_steps, &grey, &[]), &want, "grey");
        let both = points(|p| vec![p[1], 255]);
        same(png(8, 4, in_steps, &both, &[]), &want, "grey and solid");
        for depth in [1u8, 2, 4] {
            let most = (1u8 << depth) - 1;
            let low: Vec<u8> = grey.iter().map(|value| value >> (8 - depth)).collect();
            let want: Vec<u8> = low
                .iter()
                .flat_map(|value| [(u16::from(*value) * 255 / u16::from(most)) as u8; 3])
                .collect();
            same(png(depth, 0, in_steps, &low, &[]), &want, "few greys");
            let table: Vec<u8> = (0..=most)
                .flat_map(|nth| [nth, 100 + nth, 200 - nth])
                .collect();
            let want: Vec<u8> = low
                .iter()
                .flat_map(|nth| [*nth, 100 + nth, 200 - nth])
                .collect();
            same(
                png(depth, 3, in_steps, &low, &[(b"PLTE", &table)]),
                &want,
                "a table",
            );
        }
    }
}

#[test]
fn a_gif_shows_its_first_picture() {
    let (_, bytes) = file!("first.gif");
    let shown = all(bytes);
    assert_eq!((shown.width, shown.height, shown.whole), (64, 48, true));
    let far = apart(&shown.rgb, POINTS);
    assert!(far < 12.0, "{far:.2}");
}

/// Exif with a turn and a time, big end first.
fn note(turn: u8) -> Vec<u8> {
    let mut note = b"MM\x00\x2A\x00\x00\x00\x08\x00\x02".to_vec();
    note.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, turn, 0, 0]);
    note.extend([0x87, 0x69, 0, 4, 0, 0, 0, 1, 0, 0, 0, 38, 0, 0, 0, 0]);
    note.extend([0, 1, 0x90, 0x03, 0, 2, 0, 0, 0, 20, 0, 0, 0, 56, 0, 0, 0, 0]);
    note.extend(b"2026:08:14 18:30:05\0");
    note
}

fn with_note(jpeg: &[u8], turn: u8) -> Vec<u8> {
    let note = note(turn);
    let mut file = vec![0xFF, 0xD8, 0xFF, 0xE1];
    file.extend((note.len() as u16 + 8).to_be_bytes());
    file.extend(b"Exif\0\0");
    file.extend(note);
    file.extend(&jpeg[2..]);
    file
}

#[test]
fn a_photo_stands_as_the_camera_was_held() {
    let (_, bytes) = file!("one-go.jpg");
    let lying = all(bytes);
    let at = |picture: &Picture, x: usize, y: usize| -> [u8; 3] {
        picture.rgb[(y * picture.width + x) * 3..][..3]
            .try_into()
            .unwrap()
    };
    // Where the top left point of the file is seen.
    for (turn, seen) in [
        (1, (0, 0)),
        (2, (63, 0)),
        (3, (63, 47)),
        (4, (0, 47)),
        (5, (0, 0)),
        (6, (47, 0)),
        (7, (47, 63)),
        (8, (0, 63)),
    ] {
        let file = with_note(bytes, turn);
        let facts = look(&file).unwrap();
        let sideways = turn >= 5;
        let size = if sideways { (48, 64) } else { (64, 48) };
        assert_eq!((facts.width, facts.height), size, "turn {turn}");
        assert_eq!(facts.taken, Some(1_786_732_205));
        let shown = all(&file);
        assert_eq!((shown.width as u32, shown.height as u32), size);
        assert_eq!(at(&shown, seen.0, seen.1), at(&lying, 0, 0), "turn {turn}");
    }
}

#[test]
fn turning_changes_only_the_note() {
    let (_, bytes) = file!("one-go.jpg");
    for start in 1..=8 {
        let file = with_note(bytes, start);
        let once = turned(&file, 1).unwrap();
        assert_eq!(file.len(), once.len());
        let changed: Vec<usize> = (0..file.len())
            .filter(|at| file[*at] != once[*at])
            .collect();
        assert_eq!(changed.len(), 1, "one byte of the note, and no other");
        // One turn to the right: the left edge is the top one now.
        let (before, after) = (all(&file), all(&once));
        assert_eq!((before.width, before.height), (after.height, after.width));
        for (x, y) in [(0, 0), (after.width - 1, 0), (5, 20), (0, after.height - 1)] {
            let old = ((before.height - 1 - x) * before.width + y) * 3;
            let new = (y * after.width + x) * 3;
            assert_eq!(
                before.rgb[old..old + 3],
                after.rgb[new..new + 3],
                "from {start}"
            );
        }
        let round = (0..3).fold(once, |file, _| turned(&file, 1).unwrap());
        assert_eq!(round, file, "four turns give the very same file");
    }
    // A photo without a note gets one, and keeps every point.
    let once = turned(bytes, 1).unwrap();
    assert_eq!(look(&once).unwrap().width, 48);
    assert!(once.ends_with(&bytes[bytes.len() - 600..]));
    assert_eq!(
        turned(&once, 3).map(|file| all(&file).rgb),
        Some(all(bytes).rgb)
    );
    assert_eq!(turned(file!("without-loss.webp").1, 1), None);
    assert_eq!(turned(b"no photo", 1), None);
}

#[test]
fn an_iphone_photo_says_what_it_is() {
    let (_, bytes) = file!("iphone.heic");
    let facts = look(bytes).unwrap();
    assert_eq!(
        (facts.kind, facts.width, facts.height),
        (Kind::Heic, 48, 64)
    );
    assert_eq!(facts.taken, Some(1_786_732_205));
    assert!(facts.can_turn);
    assert_eq!(picture(bytes, ALL), Err(Unshown::OtherKind));
    let once = turned(bytes, 1).unwrap();
    assert_eq!(once.len(), bytes.len());
    assert_eq!(look(&once).unwrap().width, 64);
    assert_eq!(turned(&once, 3).unwrap(), bytes);
}

#[test]
fn a_file_that_was_cut_off_shows_the_part_that_came() {
    for (name, bytes) in [
        file!("one-go.jpg"),
        file!("restarts.jpg"),
        file!("with-loss.webp"),
        file!("without-loss.webp"),
    ] {
        let cut = &bytes[..bytes.len() * 3 / 4];
        let shown = picture(cut, ALL).unwrap_or_else(|why| panic!("{name}: {why:?}"));
        assert!(!shown.whole, "{name} is not whole");
        let top = 64 * 16 * 3;
        let far = apart(&shown.rgb[..top], &all(bytes).rgb[..top]);
        assert!(far < 1.0, "the top of {name} is {far:.2} away");
    }
    let file = png(8, 2, false, POINTS, &[]);
    let shown = all(&file[..file.len() * 3 / 4]);
    assert!(!shown.whole);
    assert_eq!(
        apart(&shown.rgb[..64 * 16 * 3], &POINTS[..64 * 16 * 3]),
        0.0
    );
}

#[test]
fn a_part_that_is_lost_does_not_take_the_rest_along() {
    let (_, bytes) = file!("restarts.jpg");
    let marks: Vec<usize> = (0..bytes.len() - 1)
        .filter(|at| bytes[*at] == 0xFF && (0xD0..=0xD7).contains(&bytes[at + 1]))
        .collect();
    assert_eq!(marks.len(), 2);
    let mut torn = bytes.to_vec();
    torn[marks[0] + 2..marks[1]].fill(0xFF);
    let shown = all(&torn);
    assert!(!shown.whole);
    let row = 64 * 16 * 3;
    let (first, last) = (0..row, 2 * row..3 * row);
    assert_eq!(shown.rgb[first.clone()], all(bytes).rgb[first]);
    assert_eq!(shown.rgb[last.clone()], all(bytes).rgb[last]);
}

#[test]
fn what_is_no_photo_is_refused() {
    let of = |bytes: &[u8]| picture(bytes, ALL).unwrap_err();
    assert_eq!(of(b""), Unshown::OtherKind);
    assert_eq!(of(b"<svg/>"), Unshown::OtherKind);
    assert_eq!(of(b"\xFF\xD8\xFF"), Unshown::Damaged);
    assert_eq!(of(b"\x89PNG\r\n\x1a\n"), Unshown::Damaged);
    assert_eq!(of(b"GIF89a"), Unshown::Damaged);
    assert_eq!(of(b"RIFF\0\0\0\0WEBP"), Unshown::Damaged);
    assert_eq!(of(b"\0\0\0\x0cftypheic\0\0\0\0"), Unshown::Damaged);
    // Only the head came.
    let (_, bytes) = file!("one-go.jpg");
    let scan = bytes
        .windows(2)
        .position(|mark| mark == [0xFF, 0xDA])
        .unwrap();
    assert_eq!(of(&bytes[..scan + 14]), Unshown::Damaged);
    // A tiny file that claims an enormous photo.
    let frame = bytes
        .windows(2)
        .position(|mark| mark == [0xFF, 0xC0])
        .unwrap();
    let mut huge = bytes.to_vec();
    huge[frame + 5..frame + 9].fill(0xFF);
    assert_eq!(of(&huge), Unshown::TooLarge);
    let mut huge = png(8, 2, false, POINTS, &[]);
    huge[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
    assert_eq!(of(&huge), Unshown::TooLarge);
}

/// Each row and each line that a PNG claims takes memory before the first point
/// is read. Few points in all are no excuse for a side that no photo has.
#[test]
fn a_png_with_a_side_that_no_photo_has_is_refused_by_its_head() {
    for in_steps in [false, true] {
        let looked = |width: u32, height: u32| {
            let mut file = png(8, 2, in_steps, POINTS, &[]);
            file[16..20].copy_from_slice(&width.to_be_bytes());
            file[20..24].copy_from_slice(&height.to_be_bytes());
            look(&file).map(|facts| (facts.width, facts.height))
        };
        for side in [200_001, 400_000_000] {
            assert_eq!(looked(1, side), Err(Unshown::Damaged), "{side} high");
            assert_eq!(looked(side, 1), Err(Unshown::Damaged), "{side} wide");
        }
        // The longest picture of a whole page still counts.
        assert_eq!(looked(1, 200_000), Ok((1, 200_000)));
        assert_eq!(looked(200_000, 1), Ok((200_000, 1)));
    }
}

/// Every file here with one, two or a hundred bytes that are not its own, and
/// cut off at every kind of place. Whatever comes out, it comes out.
#[test]
fn no_broken_file_stops_home() {
    let mut chance = 0x2026_1224_u64;
    let mut next = move |below: usize| {
        chance ^= chance << 13;
        chance ^= chance >> 7;
        chance ^= chance << 17;
        (chance % below as u64) as usize
    };
    let noted = with_note(file!("one-go.jpg").1, 6);
    let steps = png(
        4,
        3,
        true,
        &vec![3; 64 * 48],
        &[(b"PLTE", &[9; 48]), (b"tRNS", &[1, 2])],
    );
    let deep = png(16, 6, false, &vec![5; 64 * 48 * 8], &[]);
    let files = [
        noted.as_slice(),
        &steps,
        &deep,
        file!("in-steps.jpg").1,
        file!("in-steps-422.jpg").1,
        file!("restarts.jpg").1,
        file!("grey.jpg").1,
        file!("with-loss.webp").1,
        file!("see-through.webp").1,
        file!("without-loss.webp").1,
        file!("first.gif").1,
        file!("iphone.heic").1,
    ];
    let mut shown = 0;
    for file in files {
        for round in 0..400 {
            let mut broken = file.to_vec();
            for _ in 0..[1, 2, 100][round % 3] {
                let at = next(broken.len());
                broken[at] = next(256) as u8;
            }
            if round % 5 == 0 {
                broken.truncate(next(broken.len()));
            }
            let short = [6, 48][round % 2];
            shown += usize::from(picture(&broken, Fit { short, long: 100 }).is_ok());
            let _ = turned(&broken, 1);
        }
    }
    assert!(shown > 1000, "only {shown} of them still showed something");
}
