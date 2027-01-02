//! A picture that travels between parts is a PNG, and only the picture of it.
//! Files from a camera or a drawing program also carry places, times and names
//! of programs. Home leaves those out before anybody else gets the picture.

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// The most a picture may measure on one side.
const MAX_SIDE: u32 = 4096;

fn crc32(parts: [&[u8]; 2]) -> u32 {
    let mut crc = u32::MAX;
    for byte in parts.into_iter().flatten() {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// The same picture without anything that is not needed to show it.
pub(crate) fn only_the_picture(bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut rest = bytes.strip_prefix(SIGNATURE).ok_or("it is no PNG")?;
    let mut kept = SIGNATURE.to_vec();
    let (mut first, mut has_data) = (true, false);
    loop {
        let (length, after) = rest.split_first_chunk::<4>().ok_or("it ends too early")?;
        let length = u32::from_be_bytes(*length) as usize;
        let (name, after) = after.split_first_chunk::<4>().ok_or("it ends too early")?;
        let (body, after) = after.split_at_checked(length).ok_or("it ends too early")?;
        let (sum, after) = after.split_first_chunk::<4>().ok_or("it ends too early")?;
        if u32::from_be_bytes(*sum) != crc32([name, body]) {
            return Err("it is damaged");
        }
        if first != (name == b"IHDR") {
            return Err("its parts are in the wrong order");
        }
        first = false;
        match name {
            b"IHDR" => {
                let side = |at: usize| Some(u32::from_be_bytes(*body.get(at..)?.first_chunk()?));
                let sides = side(0).zip(side(4)).filter(|_| body.len() == 13);
                let (width, height) = sides.ok_or("its first part is damaged")?;
                if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
                    return Err("it is too large");
                }
            }
            b"IDAT" => has_data = true,
            b"PLTE" | b"tRNS" | b"IEND" => {}
            // A capital first letter means that nobody can show it without this.
            [b'A'..=b'Z', ..] => return Err("it has a part that Home does not know"),
            _ => {
                rest = after;
                continue;
            }
        }
        kept.extend_from_slice(&rest[..rest.len() - after.len()]);
        rest = after;
        if name == b"IEND" {
            return if has_data {
                Ok(kept)
            } else {
                Err("it shows nothing")
            };
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn chunk(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(name);
        out.extend_from_slice(body);
        out.extend_from_slice(&crc32([name, body]).to_be_bytes());
        out
    }

    fn header(width: u32, height: u32) -> Vec<u8> {
        let mut body = width.to_be_bytes().to_vec();
        body.extend_from_slice(&height.to_be_bytes());
        body.extend_from_slice(&[8, 0, 0, 0, 0]);
        chunk(b"IHDR", &body)
    }

    fn file(chunks: &[Vec<u8>]) -> Vec<u8> {
        [SIGNATURE.to_vec(), chunks.concat()].concat()
    }

    /// One grey dot.
    pub(crate) fn dot() -> Vec<u8> {
        let data = [
            0x78, 0x01, 0x01, 2, 0, 0xfd, 0xff, 0, 0x80, 0, 0x82, 0, 0x81,
        ];
        file(&[header(1, 1), chunk(b"IDAT", &data), chunk(b"IEND", b"")])
    }

    #[test]
    fn a_picture_loses_everything_but_the_picture() {
        let plain = dot();
        assert_eq!(only_the_picture(&plain).unwrap(), plain);
        let data = chunk(b"IDAT", &plain[41..54]);
        let end = chunk(b"IEND", b"");
        let told = file(&[
            header(1, 1),
            chunk(b"tEXt", b"Software\0Garden simulator"),
            chunk(b"eXIf", b"where and when"),
            data.clone(),
            chunk(b"tIME", &[0; 7]),
            end.clone(),
        ]);
        // What follows the end is no part of the picture either.
        let told = [told, b"a hidden note".to_vec()].concat();
        assert_eq!(only_the_picture(&told).unwrap(), plain);

        let mut damaged = plain.clone();
        damaged[45] ^= 1;
        for (why, bytes) in [
            ("no PNG", b"\xff\xd8\xff".to_vec()),
            ("ends too early", plain[..50].to_vec()),
            ("damaged", damaged),
            (
                "too large",
                file(&[header(5000, 1), data.clone(), end.clone()]),
            ),
            (
                "too large",
                file(&[header(0, 1), data.clone(), end.clone()]),
            ),
            (
                "wrong order",
                file(&[data.clone(), header(1, 1), end.clone()]),
            ),
            (
                "wrong order",
                file(&[header(1, 1), header(1, 1), data.clone(), end.clone()]),
            ),
            (
                "does not know",
                file(&[header(1, 1), chunk(b"ABCD", b""), data, end.clone()]),
            ),
            ("shows nothing", file(&[header(1, 1), end])),
        ] {
            let refusal = only_the_picture(&bytes).unwrap_err();
            assert!(refusal.contains(why), "{refusal}");
        }
    }
}
