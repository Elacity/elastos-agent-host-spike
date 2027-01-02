//! A smaller picture out of rows that come one by one, and the turn a camera
//! asks for.

use crate::Picture;

/// How large the small picture may be: its short side, and its long one.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub short: usize,
    pub long: usize,
}

impl Fit {
    /// Neither side grows, and the shape stays.
    pub fn size(self, width: usize, height: usize) -> (usize, usize) {
        let (short, long) = (width.min(height).max(1), width.max(height).max(1));
        let scale = (self.short as f64 / short as f64)
            .min(self.long as f64 / long as f64)
            .min(1.0);
        let side =
            |length: usize| ((length as f64 * scale).round() as usize).clamp(1, length.max(1));
        (side(width), side(height))
    }
}

/// Where one line of `from` points goes on a line of `to`: the first new point
/// that each touches, and how much of it falls there. The rest goes to the next.
fn shares(from: usize, to: usize) -> Vec<(usize, f32)> {
    let step = from as f64 / to as f64;
    (0..from)
        .map(|at| {
            let into = ((at as f64 / step) as usize).min(to - 1);
            let edge = (into + 1) as f64 * step;
            (into, (edge - at as f64).clamp(0.0, 1.0) as f32)
        })
        .collect()
}

/// Each new point is the mean of the area it covers. Only one row of the new
/// picture is held at a time, so a large photo needs little memory.
pub(crate) struct Shrink {
    across: Vec<(usize, f32)>,
    down: Vec<(usize, f32)>,
    line: Vec<f32>,
    now: Vec<f32>,
    next: Vec<f32>,
    area: f32,
    row: usize,
    width: usize,
    height: usize,
    out: Vec<u8>,
}

impl Shrink {
    pub(crate) fn new(from: (usize, usize), fit: Fit) -> Self {
        let (width, height) = fit.size(from.0, from.1);
        Self {
            across: shares(from.0, width),
            down: shares(from.1, height),
            line: vec![0.0; width * 3],
            now: vec![0.0; width * 3],
            next: vec![0.0; width * 3],
            area: (from.0 as f32 / width as f32) * (from.1 as f32 / height as f32),
            row: 0,
            width,
            height,
            out: Vec::with_capacity(width * height * 3),
        }
    }

    /// The next row, three bytes a point. Rows past the last are left out.
    pub(crate) fn row(&mut self, rgb: &[u8]) {
        let Some(&(into, part)) = self.down.get(self.row) else {
            return;
        };
        self.line.fill(0.0);
        for (point, &(to, share)) in rgb.chunks_exact(3).zip(&self.across) {
            let to = to * 3;
            for (colour, value) in point.iter().enumerate() {
                let value = f32::from(*value);
                self.line[to + colour] += value * share;
                if share < 1.0 {
                    if let Some(rest) = self.line.get_mut(to + 3 + colour) {
                        *rest += value * (1.0 - share);
                    }
                }
            }
        }
        for (sum, value) in self.now.iter_mut().zip(&self.line) {
            *sum += value * part;
        }
        if part < 1.0 {
            for (sum, value) in self.next.iter_mut().zip(&self.line) {
                *sum += value * (1.0 - part);
            }
        }
        self.row += 1;
        if self.down.get(self.row).is_none_or(|next| next.0 != into) {
            let area = self.area;
            let point = |sum: &f32| (sum / area + 0.5).clamp(0.0, 255.0) as u8;
            self.out.extend(self.now.iter().map(point));
            std::mem::swap(&mut self.now, &mut self.next);
            self.next.fill(0.0);
        }
    }

    /// Rows that never came are grey.
    pub(crate) fn finish(mut self) -> Picture {
        let whole = self.row >= self.down.len();
        self.out.resize(self.width * self.height * 3, 0x80);
        Picture {
            width: self.width,
            height: self.height,
            rgb: self.out,
            whole,
            colours: None,
        }
    }
}

/// Stands the picture up as the camera asked.
pub(crate) fn stand_up(picture: &mut Picture, turn: u8) {
    let (width, height) = (picture.width, picture.height);
    if !(2..=8).contains(&turn) {
        return;
    }
    let sideways = turn >= 5;
    let (new_width, new_height) = if sideways {
        (height, width)
    } else {
        (width, height)
    };
    let mut rgb = Vec::with_capacity(picture.rgb.len());
    for y in 0..new_height {
        for x in 0..new_width {
            let (from_x, from_y) = match turn {
                2 => (width - 1 - x, y),
                3 => (width - 1 - x, height - 1 - y),
                4 => (x, height - 1 - y),
                5 => (y, x),
                6 => (y, height - 1 - x),
                7 => (width - 1 - y, height - 1 - x),
                _ => (width - 1 - y, x),
            };
            let at = (from_y * width + from_x) * 3;
            rgb.extend_from_slice(&picture.rgb[at..at + 3]);
        }
    }
    (picture.width, picture.height, picture.rgb) = (new_width, new_height, rgb);
}
