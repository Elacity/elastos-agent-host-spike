//! A small picture, made here: no app needs a file for this.

/// A sunrise, 96 by 64 points, as PNG without compression.
pub fn sunrise() -> Vec<u8> {
    const WIDE: u32 = 96;
    const HIGH: u32 = 64;
    let mut lines = Vec::new();
    for y in 0..HIGH {
        lines.push(0);
        for x in 0..WIDE {
            let (dx, dy) = (x as i32 - 48, y as i32 - 44);
            let sun = dx * dx + dy * dy < 18 * 18;
            let band = (y / 6) as u8;
            lines.extend(match (y < 44, sun) {
                (true, true) => [255, 214, 90],
                (true, false) => [40 + band * 24, 50 + band * 12, 120 - band * 6],
                (false, _) => [18, 30 + band * 3, 60 + band * 4],
            });
        }
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend(WIDE.to_be_bytes());
    head.extend(HIGH.to_be_bytes());
    head.extend([8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &head);
    chunk(&mut png, b"IDAT", &stored(&lines));
    chunk(&mut png, b"IEND", &[]);
    png
}

/// `bytes` in the format of PNG's data, not made smaller.
fn stored(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut parts = bytes.chunks(65_535).peekable();
    while let Some(part) = parts.next() {
        out.push(u8::from(parts.peek().is_none()));
        let length = part.len() as u16;
        out.extend(length.to_le_bytes());
        out.extend((!length).to_le_bytes());
        out.extend(part);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in bytes {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    out.extend(((b << 16) | a).to_be_bytes());
    out
}

fn chunk(png: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let from = png.len();
    png.extend(name);
    png.extend(data);
    let sum = check_sum(&png[from..]);
    png.extend(sum.to_be_bytes());
}

fn check_sum(bytes: &[u8]) -> u32 {
    let mut sum = u32::MAX;
    for byte in bytes {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            let odd = sum & 1 == 1;
            sum >>= 1;
            if odd {
                sum ^= 0xedb8_8320;
            }
        }
    }
    !sum
}
