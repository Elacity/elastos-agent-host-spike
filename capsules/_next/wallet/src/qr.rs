//! The square to scan. Home makes the code of an address; Wallet draws it.

/// Pixels for one cell, and the empty cells around the code that a camera needs.
const CELL: usize = 8;
const EDGE: usize = 4;

/// A black and white PNG, or `None` when `code` is no such square.
pub fn png(code: &[String]) -> Option<Vec<u8>> {
    let size = code.len();
    let square = (21..=177).contains(&size)
        && (size - 17).is_multiple_of(4)
        && code
            .iter()
            .all(|line| line.len() == size && line.bytes().all(|it| b"01".contains(&it)));
    if !square {
        return None;
    }
    let side = (size + 2 * EDGE) * CELL;
    let mut rows = Vec::with_capacity(side * (side / 8 + 1));
    for line in 0..size + 2 * EDGE {
        // One byte is one cell: eight pixels, white where the bits are set.
        let mut row = vec![0u8];
        for cell in 0..size + 2 * EDGE {
            let dark = line
                .checked_sub(EDGE)
                .and_then(|line| code.get(line))
                .zip(cell.checked_sub(EDGE))
                .and_then(|(line, cell)| line.as_bytes().get(cell))
                .is_some_and(|cell| *cell == b'1');
            row.push(if dark { 0x00 } else { 0xff });
        }
        for _ in 0..CELL {
            rows.extend_from_slice(&row);
        }
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&(side as u32).to_be_bytes());
    head.extend_from_slice(&(side as u32).to_be_bytes());
    head.extend_from_slice(&[1, 0, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &stored(&rows));
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

/// The zlib form of `bytes` without any packing.
fn stored(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut pieces = bytes.chunks(0xffff).peekable();
    while let Some(piece) = pieces.next() {
        out.push(u8::from(pieces.peek().is_none()));
        let length = piece.len() as u16;
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&(!length).to_le_bytes());
        out.extend_from_slice(piece);
    }
    let (mut low, mut high) = (1u32, 0u32);
    for byte in bytes {
        low = (low + u32::from(*byte)) % 65_521;
        high = (high + low) % 65_521;
    }
    out.extend_from_slice(&(high << 16 | low).to_be_bytes());
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut sum = !0u32;
    for byte in kind.iter().chain(data) {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 {
                sum >> 1 ^ 0xedb8_8320
            } else {
                sum >> 1
            };
        }
    }
    out.extend_from_slice(&(!sum).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_becomes_a_picture_that_home_reads() {
        let code: Vec<String> = (0..21)
            .map(|line| "10".repeat(11)[line % 2..][..21].into())
            .collect();
        let png = png(&code).expect("a square");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.ends_with(b"IEND\xae\x42\x60\x82"));
        let side = ((21 + 8) * 8u32).to_be_bytes();
        assert_eq!((&png[16..20], &png[20..24]), (&side[..], &side[..]));
        // The first line of cells after the edge: its first cell is dark.
        let line = 29 + 1;
        let start = 41 + 2 + 5 + line * 8 * EDGE;
        assert_eq!(
            &png[start..start + 7],
            &[0, 0xff, 0xff, 0xff, 0xff, 0x00, 0xff]
        );
    }

    #[test]
    fn anything_else_is_no_code() {
        for bad in [
            vec![],
            vec!["01".to_string()],
            vec!["0".repeat(21); 20],
            vec!["0".repeat(22); 22],
            vec!["2".repeat(21); 21],
            vec!["é".repeat(21); 21],
        ] {
            assert!(png(&bad).is_none());
        }
    }
}
