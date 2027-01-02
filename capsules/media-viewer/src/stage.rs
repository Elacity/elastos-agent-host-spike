//! Draws a model as a person looks at it: turned, nearer or farther. The app
//! has no picture card, so it fills each triangle itself, and only when
//! something changed.

use crate::model::{Model, Point, Triangle};

pub const SIZE: (u32, u32) = (640, 480);
const WIDTH: usize = SIZE.0 as usize;
const HEIGHT: usize = SIZE.1 as usize;
const GROUND: u16 = 0x10a3;
const NEAREST: f32 = 20.0;
const FARTHEST: f32 = 0.2;

/// Where the person looks from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Around the model, and over or under it, in radians.
    pub around: f32,
    pub over: f32,
    pub near: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            around: 0.55,
            over: 0.4,
            near: 1.0,
        }
    }
}

impl Look {
    pub fn turned(self, around: f32, over: f32) -> Self {
        Self {
            around: (self.around + around) % std::f32::consts::TAU,
            // From straight above to straight below, and not over the top.
            over: (self.over + over).clamp(-1.57, 1.57),
            ..self
        }
    }

    pub fn nearer(self, times: f32) -> Self {
        let near = (self.near * times).clamp(FARTHEST, NEAREST);
        Self { near, ..self }
    }

    /// A point as this look sees it: to the right, up, and towards the person.
    fn sees(&self, [x, y, z]: Point, (around, over): ((f32, f32), (f32, f32))) -> Point {
        let (right, deep) = (x * around.1 + z * around.0, z * around.1 - x * around.0);
        [
            right,
            y * over.1 - deep * over.0,
            y * over.0 + deep * over.1,
        ]
    }
}

pub struct Stage {
    points: Vec<u16>,
    /// How near the point is that was drawn at each place.
    depth: Vec<f32>,
    /// Steps of work for the last picture, about.
    pub work: usize,
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            points: vec![GROUND; WIDTH * HEIGHT],
            depth: vec![f32::MIN; WIDTH * HEIGHT],
            work: 0,
        }
    }
}

fn shaded(colour: [u8; 3], light: f32) -> u16 {
    let [red, green, blue] = colour.map(|side| (f32::from(side) * light).min(255.0) as u16);
    red >> 3 << 11 | green >> 2 << 5 | blue >> 3
}

impl Stage {
    /// The picture as Home takes it, two bytes a point.
    pub fn draw(&mut self, model: &Model, look: &Look) -> Vec<u8> {
        self.points.fill(GROUND);
        self.depth.fill(f32::MIN);
        self.work = WIDTH * HEIGHT * 8 + model.triangles.len() * 220;
        let turns = (look.around.sin_cos(), look.over.sin_cos());
        for triangle in &model.triangles {
            self.fill(triangle, look, turns);
        }
        self.points.iter().flat_map(|it| it.to_le_bytes()).collect()
    }

    fn fill(&mut self, triangle: &Triangle, look: &Look, turns: ((f32, f32), (f32, f32))) {
        let seen = triangle.at.map(|point| look.sees(point, turns));
        let [a, b, c] = seen;
        let side = |from: Point, to: Point| [0, 1, 2].map(|at| to[at] - from[at]);
        let (u, v) = (side(a, b), side(a, c));
        let across = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let long = across.iter().map(|it| it * it).sum::<f32>().sqrt();
        if long <= 0.0 {
            return;
        }
        // Both sides are lit: many files do not say which one is outside.
        let towards = if across[2] < 0.0 { -1.0 } else { 1.0 } / long;
        let [right, up, front] = across.map(|it| it * towards);
        let light = 0.35 + 0.5 * front + 0.22 * up.max(0.0) + 0.1 * right.max(0.0);
        let colour = shaded(triangle.colour, light);
        // What is nearer is a little larger.
        let scale = look.near * 0.46 * HEIGHT as f32;
        let [a, b, c] = seen.map(|[x, y, z]| {
            let size = scale / (1.0 - z * 0.25);
            [
                WIDTH as f32 / 2.0 + x * size,
                HEIGHT as f32 / 2.0 - y * size,
                z,
            ]
        });
        let bound = |side: usize, most: usize| {
            let least = a[side].min(b[side]).min(c[side]).floor().max(0.0);
            let last = a[side]
                .max(b[side])
                .max(c[side])
                .ceil()
                .min(most as f32 - 1.0);
            (least as usize, last as usize, least <= last)
        };
        let ((left, right, wide), (top, bottom, high)) = (bound(0, WIDTH), bound(1, HEIGHT));
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if !wide || !high || area == 0.0 || !area.is_finite() {
            return;
        }
        self.work += (right - left + 1) * (bottom - top + 1) * 14;
        // How much of each corner a place has, and how that changes by a step.
        let part = |from: Point, to: Point| {
            let (right, down) = ((from[1] - to[1]) / area, (to[0] - from[0]) / area);
            let (x, y) = (left as f32 + 0.5, top as f32 + 0.5);
            ((x - from[0]) * right + (y - from[1]) * down, right, down)
        };
        let (of_c, of_a, of_b) = (part(a, b), part(b, c), part(c, a));
        for y in top..=bottom {
            let down = (y - top) as f32;
            let start = |it: (f32, f32, f32)| it.0 + down * it.2;
            let (mut wa, mut wb, mut wc) = (start(of_a), start(of_b), start(of_c));
            for at in y * WIDTH + left..=y * WIDTH + right {
                if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                    let near = wa * a[2] + wb * b[2] + wc * c[2];
                    if near > self.depth[at] {
                        self.depth[at] = near;
                        self.points[at] = colour;
                    }
                }
                wa += of_a.1;
                wb += of_b.1;
                wc += of_c.1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture::{cube, stl};

    fn points(bytes: &[u8]) -> Vec<u16> {
        let points = bytes.chunks_exact(2);
        points
            .map(|it| u16::from_le_bytes([it[0], it[1]]))
            .collect()
    }

    fn model() -> Model {
        Model::read("a.stl", &stl(&cube(2.0))).unwrap()
    }

    fn drawn(look: Look) -> Vec<u16> {
        points(&Stage::default().draw(&model(), &look))
    }

    fn covered(points: &[u16]) -> usize {
        points.iter().filter(|it| **it != GROUND).count()
    }

    #[test]
    fn a_cube_from_the_front_is_a_square_of_one_shade() {
        let front = Look {
            around: 0.0,
            over: 0.0,
            near: 1.0,
        };
        let points = drawn(front);
        let middle = points[HEIGHT / 2 * WIDTH + WIDTH / 2];
        let shades: std::collections::BTreeSet<_> = points.iter().collect();
        assert_eq!(shades.len(), 2, "the ground and one side");
        let row = &points[HEIGHT / 2 * WIDTH..][..WIDTH];
        let column = points.iter().skip(WIDTH / 2).step_by(WIDTH);
        let wide = row.iter().filter(|it| **it == middle).count();
        let high = column.filter(|it| **it == middle).count();
        assert!(
            wide.abs_diff(high) <= 1 && wide.abs_diff(298) <= 3,
            "{wide} by {high}"
        );
        // Without a hole between its two triangles.
        assert!(covered(&points).abs_diff(wide * high) <= wide + high);
    }

    #[test]
    fn turning_shows_other_sides_and_nearer_is_larger() {
        let look = Look::default();
        let points = drawn(look);
        let shades: std::collections::BTreeSet<_> = points.iter().collect();
        assert_eq!(shades.len(), 4, "the ground and three sides");
        assert_ne!(points, drawn(look.turned(0.5, 0.0)));
        assert_ne!(points, drawn(look.turned(0.0, 0.3)));
        let more = covered(&points) as f32 / covered(&drawn(look.nearer(0.5))) as f32;
        assert!((3.8..4.2).contains(&more), "{more}");
        assert_eq!(covered(&drawn(look.nearer(100.0))), WIDTH * HEIGHT);
    }

    #[test]
    fn what_is_nearer_covers_what_is_behind_it_in_any_order() {
        let mut other = model();
        other.triangles.reverse();
        for look in [Look::default(), Look::default().turned(2.0, -1.0)] {
            assert_eq!(points(&Stage::default().draw(&other, &look)), drawn(look));
        }
    }

    #[test]
    fn a_look_stays_within_its_bounds() {
        let look = Look::default().turned(1_000.0, 1_000.0).nearer(0.000_01);
        assert!(look.around.abs() <= 6.3 && look.over <= 1.57 && look.near == FARTHEST);
        assert_eq!(look.nearer(f32::MAX).near, NEAREST);
        assert_eq!(Look::default().turned(0.0, -99.0).over, -1.57);
    }

    #[test]
    fn no_triangle_leads_out_of_the_picture() {
        let far = [[-1e30, 1e30, 0.0], [1e30, 1e30, 0.0], [0.0, -1e30, 1.0]];
        let flat = [[0.0; 3]; 3];
        let line = [[0.0; 3], [1.0, 0.0, 0.0], [0.5, 0.0, 0.0]];
        let out = [[50.0, 0.0, 0.0], [51.0, 0.0, 0.0], [50.0, 1.0, 0.0]];
        let triangles = [far, flat, line, out].map(|at| Triangle { at, colour: [9; 3] });
        let model = Model {
            triangles: triangles.to_vec(),
        };
        let bytes = Stage::default().draw(&model, &Look::default().nearer(NEAREST));
        assert_eq!(bytes.len(), WIDTH * HEIGHT * 2);
    }
}
