//! The picture of the console for Home: two bytes for a point, and only the
//! part of it that changed.

use elastos_capsule_os::v3::words::Area;

/// What Home shows now, so that the next picture can leave the rest out.
#[derive(Default)]
pub struct Shown {
    width: u32,
    height: u32,
    points: Vec<u16>,
    whole: bool,
}

impl Shown {
    /// The next picture goes out whole: nobody saw the last one, or the
    /// surface is a new one.
    pub fn forget(&mut self) {
        self.whole = false;
    }

    /// The part of a new picture that differs, and its bytes, lowest first.
    /// A picture that is all the same is one point of it: Home still wants one
    /// for each sixtieth of a second, because it keeps the time.
    pub fn next(&mut self, (width, height): (u32, u32), points: &[u16]) -> (Area, Vec<u8>) {
        let line = width as usize;
        let same_size = (width, height) == (self.width, self.height);
        let mut area = Area {
            x: 0,
            y: 0,
            width,
            height,
        };
        if same_size && self.whole && self.points.len() == points.len() {
            let (mut left, mut right) = (line, 0);
            let (mut top, mut bottom) = (height, 0);
            let lines = points
                .chunks_exact(line)
                .zip(self.points.chunks_exact(line));
            for (y, (new, old)) in (0..).zip(lines) {
                if new == old {
                    continue;
                }
                (top, bottom) = (top.min(y), y + 1);
                let differs = |(new, old): (&u16, &u16)| new != old;
                let first = new.iter().zip(old).position(differs).unwrap_or(line);
                let last = new.iter().zip(old).rposition(differs).unwrap_or(0);
                (left, right) = (left.min(first), right.max(last + 1));
            }
            area = match top < bottom {
                true => Area {
                    x: left as u32,
                    y: top,
                    width: (right - left) as u32,
                    height: bottom - top,
                },
                false => Area {
                    width: 1,
                    height: 1,
                    ..area
                },
            };
        }
        self.points.clear();
        self.points.extend_from_slice(points);
        (self.width, self.height, self.whole) = (width, height, true);
        (area, self.bytes(area))
    }

    fn bytes(&self, area: Area) -> Vec<u8> {
        let (line, from, len) = (self.width as usize, area.x as usize, area.width as usize);
        let mut bytes = Vec::with_capacity(len * area.height as usize * 2);
        let lines = self.points.chunks_exact(line);
        for points in lines.skip(area.y as usize).take(area.height as usize) {
            let part = &points[from..from + len];
            bytes.extend(part.iter().flat_map(|point| point.to_le_bytes()));
        }
        bytes
    }
}

/// One point: red, green and blue of eight bits as five, six and five. The
/// console itself has five of each.
pub fn point(rgb: u32) -> u16 {
    let (red, green, blue) = (rgb & 0xff, rgb >> 8 & 0xff, rgb >> 16 & 0xff);
    ((red >> 3) << 11 | (green >> 2) << 5 | blue >> 3) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: u32, y: u32, width: u32, height: u32) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    /// Puts what goes out over an old picture, as Home does.
    fn drawn(on: &mut [u16], line: u32, area: Area, bytes: &[u8]) {
        assert_eq!(bytes.len() as u32, area.width * area.height * 2);
        for (at, point) in bytes.chunks_exact(2).enumerate() {
            let (x, y) = (at as u32 % area.width, at as u32 / area.width);
            let to = (area.y + y) * line + area.x + x;
            on[to as usize] = u16::from_le_bytes([point[0], point[1]]);
        }
    }

    #[test]
    fn only_the_part_that_changed_goes_out() {
        let mut shown = Shown::default();
        let mut now = vec![7; 240 * 160];
        let mut home = vec![0; 240 * 160];
        let mut step = |now: &[u16], shown: &mut Shown| {
            let (part, bytes) = shown.next((240, 160), now);
            drawn(&mut home, 240, part, &bytes);
            assert_eq!(home, now);
            part
        };
        assert_eq!(step(&now, &mut shown), area(0, 0, 240, 160));
        assert_eq!(step(&now, &mut shown), area(0, 0, 1, 1));
        now[5 * 240 + 10] = 1;
        assert_eq!(step(&now, &mut shown), area(10, 5, 1, 1));
        now[2 * 240 + 200] = 1;
        now[90 * 240 + 4] = 2;
        assert_eq!(step(&now, &mut shown), area(4, 2, 197, 89));
        now[159 * 240 + 239] = 3;
        now[0] = 3;
        assert_eq!(step(&now, &mut shown), area(0, 0, 240, 160));
        // Nobody saw it, so the next one is whole although nothing changed.
        shown.forget();
        assert_eq!(step(&now, &mut shown), area(0, 0, 240, 160));
    }

    #[test]
    fn a_screen_of_another_size_goes_out_whole() {
        let mut shown = Shown::default();
        shown.next((240, 160), &vec![1; 240 * 160]);
        let (part, bytes) = shown.next((160, 144), &vec![1; 160 * 144]);
        assert_eq!(part, area(0, 0, 160, 144));
        assert_eq!(bytes.len(), 160 * 144 * 2);
        assert_eq!(
            shown.next((160, 144), &vec![1; 160 * 144]).0,
            area(0, 0, 1, 1)
        );
    }

    #[test]
    fn every_colour_of_the_console_stays_what_it_is() {
        assert_eq!(point(0x00_00_ff), 0xf800);
        assert_eq!(point(0x00_ff_00), 0x07e0);
        assert_eq!(point(0xff_00_00), 0x001f);
        for five in 0..32u32 {
            // The engine widens five bits to eight, and Home does it again.
            let eight = five << 3 | five >> 2;
            let point = u32::from(point(eight << 16 | eight << 8 | eight));
            let (red, green, blue) = (point >> 11, point >> 5 & 63, point & 31);
            assert_eq!((red << 3 | red >> 2, blue << 3 | blue >> 2), (eight, eight));
            assert!((green << 2 | green >> 4).abs_diff(eight) < 4, "{five}");
        }
    }
}
