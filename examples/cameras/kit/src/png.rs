//! Just enough PNG: writes 8-bit colour, reads 8-bit grey, colour and palette.

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, PartialEq, Debug)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// Three bytes for each dot, row by row.
    pub rgb: Vec<u8>,
}

fn crc(parts: [&[u8]; 2]) -> u32 {
    let mut crc = u32::MAX;
    for byte in parts.into_iter().flatten() {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, name: &[u8], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(body);
    out.extend_from_slice(&crc([name, body]).to_be_bytes());
}

impl Image {
    pub fn new(width: usize, height: usize, colour: [u8; 3]) -> Self {
        Self {
            width,
            height,
            rgb: colour.repeat(width * height),
        }
    }

    pub fn dot(&mut self, x: usize, y: usize, colour: [u8; 3]) {
        if x < self.width && y < self.height {
            let at = (y * self.width + x) * 3;
            self.rgb[at..at + 3].copy_from_slice(&colour);
        }
    }

    pub fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let at = (y * self.width + x) * 3;
        [self.rgb[at], self.rgb[at + 1], self.rgb[at + 2]]
    }

    pub fn write(&self) -> Vec<u8> {
        let mut rows = Vec::with_capacity(self.rgb.len() + self.height);
        for row in self.rgb.chunks(self.width * 3) {
            rows.push(0);
            rows.extend_from_slice(row);
        }
        let mut header = (self.width as u32).to_be_bytes().to_vec();
        header.extend_from_slice(&(self.height as u32).to_be_bytes());
        header.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut out = SIGNATURE.to_vec();
        chunk(&mut out, b"IHDR", &header);
        chunk(
            &mut out,
            b"IDAT",
            &miniz_oxide::deflate::compress_to_vec_zlib(&rows, 6),
        );
        chunk(&mut out, b"IEND", &[]);
        out
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(SIGNATURE)?;
        let (mut width, mut height, mut channels, mut colour) = (0, 0, 0, 0);
        let (mut palette, mut packed) = (Vec::new(), Vec::new());
        loop {
            let length = u32::from_be_bytes(*rest.first_chunk()?) as usize;
            let (name, body) = (rest.get(4..8)?, rest.get(8..8usize.checked_add(length)?)?);
            match name {
                b"IHDR" => {
                    width = u32::from_be_bytes(*body.first_chunk()?) as usize;
                    height = u32::from_be_bytes(*body.get(4..)?.first_chunk()?) as usize;
                    colour = *body.get(9)?;
                    channels = match colour {
                        0 | 3 => 1,
                        2 => 3,
                        4 => 2,
                        6 => 4,
                        _ => return None,
                    };
                    // 8 bits, and not in several passes.
                    if body[8] != 8 || body[12] != 0 || width == 0 || height == 0 {
                        return None;
                    }
                }
                b"PLTE" => palette = body.to_vec(),
                b"IDAT" => packed.extend_from_slice(body),
                b"IEND" => break,
                _ => {}
            }
            rest = rest.get(length + 12..)?;
        }
        let line = width.checked_mul(channels)?;
        let most = (line + 1)
            .checked_mul(height)
            .filter(|size| *size <= 32 * 1024 * 1024)?;
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, most).ok()?;
        if raw.len() != most {
            return None;
        }
        let mut before = vec![0u8; line];
        let mut rgb = Vec::with_capacity(width * height * 3);
        for row in raw.chunks(line + 1) {
            let mut now = row[1..].to_vec();
            for at in 0..line {
                let left = if at >= channels {
                    now[at - channels]
                } else {
                    0
                };
                let corner = if at >= channels {
                    before[at - channels]
                } else {
                    0
                };
                let up = before[at];
                let add = match row[0] {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                    4 => {
                        let near = i16::from(left) + i16::from(up) - i16::from(corner);
                        let far = |value: u8| (near - i16::from(value)).abs();
                        if far(left) <= far(up) && far(left) <= far(corner) {
                            left
                        } else if far(up) <= far(corner) {
                            up
                        } else {
                            corner
                        }
                    }
                    _ => return None,
                };
                now[at] = now[at].wrapping_add(add);
            }
            for dot in now.chunks(channels) {
                match colour {
                    0 | 4 => rgb.extend_from_slice(&[dot[0]; 3]),
                    3 => rgb.extend_from_slice(palette.get(usize::from(dot[0]) * 3..)?.get(..3)?),
                    _ => rgb.extend_from_slice(&dot[..3]),
                }
            }
            before = now;
        }
        Some(Self { width, height, rgb })
    }

    /// The same picture in another size, by the nearest dots.
    pub fn sized(&self, width: usize, height: usize) -> Self {
        let mut out = Self::new(width, height, [0; 3]);
        for y in 0..height {
            for x in 0..width {
                out.dot(
                    x,
                    y,
                    self.at(x * self.width / width, y * self.height / height),
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_picture_reads_back() {
        let mut image = Image::new(7, 5, [10, 20, 30]);
        image.dot(6, 4, [255, 0, 1]);
        assert_eq!(Image::read(&image.write()), Some(image.clone()));
        assert_eq!(image.sized(14, 10).at(13, 9), [255, 0, 1]);
        let mut cut = image.write();
        cut.truncate(60);
        assert_eq!(Image::read(&cut), None);
    }
}
