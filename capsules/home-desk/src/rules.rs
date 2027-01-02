//! Where things may stand. All numbers are those of the desktop that people
//! know, so a kept window comes back where it was.
use elastos_home_desk::{DeskRules, Placed, Px, Rect, Snap, Spot};

pub const LEAST_W: Px = 320;
pub const LEAST_H: Px = 220;
const SIDE: Px = 8;
const TOP: Px = 8;
/// Room for the Dock with the names under its icons.
const BOTTOM: Px = 88;
const KEEP_W: Px = 96;
const KEEP_H: Px = 32;
const SNAP: Px = 28;
const GUTTER: Px = 8;

pub const ICON_W: Px = 92;
pub const ICON_H: Px = 98;
const MARGIN: Px = 12;
/// From one icon to the next.
pub const ICON_STEP_X: Px = 96;
pub const ICON_STEP_Y: Px = 104;

/// The area below the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub w: Px,
    pub h: Px,
}

fn within(value: Px, least: Px, most: Px) -> Px {
    // A small screen can have less room than the least size. Then it is the
    // upper left corner that stays in sight.
    if most < least {
        least
    } else {
        value.clamp(least, most)
    }
}

impl Area {
    fn room_w(self) -> Px {
        (self.w - 2 * SIDE).max(LEAST_W)
    }

    fn room_h(self) -> Px {
        (self.h - TOP - BOTTOM).max(LEAST_H)
    }

    /// The window inside the screen. `partly`: as far outside as a person may
    /// drag it.
    pub fn fit(self, window: Rect, partly: bool) -> Rect {
        let w = window.w.max(1).min(self.room_w());
        let h = window.h.max(1).min(self.room_h());
        if partly {
            let seen = KEEP_W.min(w);
            let x = within(window.x, SIDE.min(seen - w), SIDE.max(self.w - seen));
            let y = within(window.y, TOP - KEEP_H, TOP.max(self.h - BOTTOM - KEEP_H));
            return Rect { x, y, w, h };
        }
        let x = within(window.x, SIDE, SIDE.max(self.w - w - SIDE));
        let y = within(window.y, TOP, TOP.max(self.h - h - BOTTOM));
        let h = h.min((self.h - y - BOTTOM).max(LEAST_H));
        Rect { x, y, w, h }
    }

    pub fn centred(self, w: Px, h: Px, step: Px) -> Rect {
        let fitted = self.fit(Rect::new(0, 0, w, h), false);
        let x = (self.w - fitted.w) / 2 + step * 26;
        let y = TOP + (self.h - TOP - BOTTOM - fitted.h) / 2 + step * 22;
        self.fit(Rect { x, y, w, h }, false)
    }

    /// The place of a window at an edge, in a corner or over the whole desktop.
    pub fn placed(self, placed: Placed, free: Rect) -> Rect {
        let (all_w, all_h) = (self.room_w(), self.room_h());
        let w = ((all_w - GUTTER) / 2).max(LEAST_W);
        let h = ((all_h - GUTTER) / 2).max(LEAST_H);
        let right = SIDE + all_w - w;
        let low = TOP + all_h - h;
        match placed {
            Placed::Free => free,
            Placed::Maximized => Rect::new(SIDE, TOP, all_w, all_h),
            Placed::Left => Rect::new(SIDE, TOP, w, all_h),
            Placed::Right => Rect::new(right, TOP, w, all_h),
            Placed::Nw => Rect::new(SIDE, TOP, w, h),
            Placed::Ne => Rect::new(right, TOP, w, h),
            Placed::Sw => Rect::new(SIDE, low, w, h),
            Placed::Se => Rect::new(right, low, w, h),
            Placed::FullScreen => Rect::new(0, 0, self.w.max(1), self.h.max(1)),
        }
    }

    /// The corners come first: they lie inside the edges.
    pub fn snaps(self) -> Vec<Snap> {
        let low = self.h - BOTTOM;
        let (right, down) = (self.w - SNAP, low - SNAP);
        let edges = [
            (Placed::Nw, Rect::new(0, 0, SNAP, SNAP)),
            (Placed::Ne, Rect::new(right, 0, SNAP, SNAP)),
            (Placed::Sw, Rect::new(0, down, SNAP, SNAP)),
            (Placed::Se, Rect::new(right, down, SNAP, SNAP)),
            (Placed::Left, Rect::new(0, 0, SNAP, low.max(0))),
            (Placed::Right, Rect::new(right, 0, SNAP, low.max(0))),
        ];
        let snap = |(placed, edge)| Snap {
            id: snap_name(placed).into(),
            edge,
            to: self.placed(placed, Rect::default()),
        };
        edges.into_iter().map(snap).collect()
    }

    pub fn desk_rules(self) -> DeskRules {
        DeskRules {
            least_w: LEAST_W,
            least_h: LEAST_H,
            side: SIDE,
            top: TOP,
            bottom: BOTTOM,
            keep_w: KEEP_W,
            keep_h: KEEP_H,
            snaps: self.snaps(),
            icon_w: ICON_W,
            icon_h: ICON_H,
        }
    }

    pub fn icon(self, spot: Spot) -> Spot {
        Spot {
            x: within(spot.x, MARGIN, (self.w - ICON_W - MARGIN).max(MARGIN)),
            y: within(spot.y, MARGIN, (self.h - ICON_H - MARGIN).max(MARGIN)),
        }
    }

    /// Columns from the left, each from above.
    pub fn icon_place(self, index: usize) -> Spot {
        let rows = ((self.h - 2 * MARGIN).max(ICON_STEP_Y) / ICON_STEP_Y).max(1);
        let index = index.min(10_000) as Px;
        Spot {
            x: MARGIN + index / rows * ICON_STEP_X,
            y: MARGIN + index % rows * ICON_STEP_Y,
        }
    }

    pub fn free_icon_place(self, taken: &[Spot], from: usize) -> Spot {
        (from..from + 200)
            .map(|index| self.icon(self.icon_place(index)))
            .find(|spot| !overlaps(*spot, taken))
            .unwrap_or_else(|| self.icon(self.icon_place(from)))
    }

    /// The next place of the grid, or where it was dropped if that is taken.
    pub fn on_grid(self, spot: Spot, taken: &[Spot]) -> Spot {
        let free = self.icon(spot);
        let near = |value: Px, gap: Px| {
            let steps = (value - MARGIN + gap / 2).div_euclid(gap);
            MARGIN + steps * gap
        };
        let grid = self.icon(Spot {
            x: near(free.x, ICON_STEP_X),
            y: near(free.y, ICON_STEP_Y),
        });
        if overlaps(grid, taken) {
            free
        } else {
            grid
        }
    }

    /// All windows side by side, none larger than it is and none changed in
    /// its proportions. `top` is kept free for the row of spaces.
    pub fn tiles(self, windows: &[Rect], top: Px) -> Vec<Rect> {
        let count = windows.len() as Px;
        if count == 0 {
            return Vec::new();
        }
        const ROOM: Px = 24;
        let (all_w, all_h) = (self.w.max(1), (self.h - top - BOTTOM).max(1));
        // The number of columns that leaves the largest tiles.
        let size = |columns: Px| {
            let rows = (count + columns - 1) / columns;
            let w = (all_w - ROOM * (columns + 1)) / columns;
            let h = (all_h - ROOM * (rows + 1)) / rows;
            (w.max(1), h.max(1))
        };
        let scale = |(w, h): (Px, Px), window: &Rect| {
            let (from_w, from_h) = (window.w.max(1) as f64, window.h.max(1) as f64);
            (w as f64 / from_w).min(h as f64 / from_h).min(1.0)
        };
        let columns = (1..=count)
            .max_by(|a, b| {
                let least = |columns| {
                    let cell = size(columns);
                    let scales = windows.iter().map(|window| scale(cell, window));
                    scales.fold(f64::MAX, f64::min)
                };
                // Fewer columns when both are the same.
                least(*a).total_cmp(&least(*b)).then(b.cmp(a))
            })
            .unwrap_or(1);
        let (cell_w, cell_h) = size(columns);
        let rows = (count + columns - 1) / columns;
        let tile = |(index, window): (usize, &Rect)| {
            let index = index as Px;
            let (row, column) = (index / columns, index % columns);
            // The last row may be shorter. It stands in the middle.
            let in_row = if row == rows - 1 {
                count - row * columns
            } else {
                columns
            };
            let left = (all_w - in_row * cell_w - (in_row - 1) * ROOM) / 2;
            let by = scale((cell_w, cell_h), window);
            let w = ((window.w as f64 * by) as Px).max(1);
            let h = ((window.h as f64 * by) as Px).max(1);
            Rect {
                x: left + column * (cell_w + ROOM) + (cell_w - w) / 2,
                y: top + ROOM + row * (cell_h + ROOM) + (cell_h - h) / 2,
                w,
                h,
            }
        };
        windows.iter().enumerate().map(tile).collect()
    }
}

pub fn overlaps(spot: Spot, taken: &[Spot]) -> bool {
    taken
        .iter()
        .any(|other| (spot.x - other.x).abs() < ICON_W && (spot.y - other.y).abs() < ICON_H)
}

/// The names in the kept file, and of the places to drop a window on.
pub fn snap_name(placed: Placed) -> &'static str {
    match placed {
        Placed::Left => "left",
        Placed::Right => "right",
        Placed::Nw => "nw",
        Placed::Ne => "ne",
        Placed::Sw => "sw",
        Placed::Se => "se",
        Placed::Free | Placed::Maximized | Placed::FullScreen => "",
    }
}

pub fn snap_named(name: &str) -> Option<Placed> {
    [
        Placed::Left,
        Placed::Right,
        Placed::Nw,
        Placed::Ne,
        Placed::Sw,
        Placed::Se,
    ]
    .into_iter()
    .find(|placed| snap_name(*placed) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESK: Area = Area { w: 1280, h: 760 };

    #[test]
    fn a_window_stays_inside_and_a_dragged_one_can_be_caught() {
        let far = Rect::new(5_000, 5_000, 2_000, 2_000);
        let fitted = DESK.fit(far, false);
        assert_eq!(fitted, Rect::new(8, 8, 1264, 664));
        let small = Rect::new(-900, -900, 400, 300);
        assert_eq!(DESK.fit(small, true), Rect::new(-304, -24, 400, 300));
        let low = DESK.fit(Rect::new(9_000, 9_000, 400, 300), true);
        assert_eq!((low.x, low.y), (1280 - 96, 760 - 88 - 32));
        // A phone has less room than the least size. Nothing panics.
        let phone = Area { w: 300, h: 200 };
        let fitted = phone.fit(small, false);
        assert_eq!((fitted.x, fitted.y), (8, 8));
        phone.fit(small, true);
    }

    #[test]
    fn halves_and_corners_fill_the_desktop() {
        let free = Rect::new(1, 2, 3, 4);
        let at = |placed| DESK.placed(placed, free);
        assert_eq!(at(Placed::Free), free);
        assert_eq!(at(Placed::Maximized), Rect::new(8, 8, 1264, 664));
        assert_eq!(at(Placed::Left).right() + 8, at(Placed::Right).x);
        assert_eq!(at(Placed::Right).right(), 1272);
        assert_eq!(at(Placed::Nw).bottom() + 8, at(Placed::Sw).y);
        assert_eq!(at(Placed::Se).bottom(), 672);
        let snaps = DESK.snaps();
        assert_eq!(snaps[0].id, "nw");
        for snap in snaps {
            let placed = snap_named(&snap.id).unwrap();
            assert_eq!(snap.to, at(placed));
        }
        assert_eq!(snap_named(""), None);
    }

    #[test]
    fn icons_find_a_place_of_their_own() {
        let mut taken = Vec::new();
        for index in 0..30 {
            let spot = DESK.free_icon_place(&taken, index);
            assert!(!overlaps(spot, &taken), "{index}");
            taken.push(spot);
        }
        let dropped = Spot { x: 640, y: 333 };
        let on_grid = DESK.on_grid(dropped, &[]);
        assert_eq!(on_grid, Spot { x: 684, y: 324 });
        assert_eq!(DESK.on_grid(dropped, &[on_grid]), dropped);
        assert_eq!(DESK.icon(Spot { x: -9, y: 9_999 }), Spot { x: 12, y: 650 });
    }

    #[test]
    fn tiles_do_not_touch_and_keep_their_proportions() {
        for count in 1..=20 {
            let windows: Vec<_> = (0..count)
                .map(|n| Rect::new(0, 0, 400 + 40 * n, 300 + 13 * n))
                .collect();
            let tiles = DESK.tiles(&windows, 120);
            assert_eq!(tiles.len(), windows.len());
            for (at, tile) in tiles.iter().enumerate() {
                assert!(tile.x >= 0 && tile.right() <= DESK.w, "{count}: {tile:?}");
                assert!(
                    tile.y >= 120 && tile.bottom() <= DESK.h,
                    "{count}: {tile:?}"
                );
                assert!(tile.w <= windows[at].w);
                for other in &tiles[at + 1..] {
                    let apart = tile.right() <= other.x
                        || other.right() <= tile.x
                        || tile.bottom() <= other.y
                        || other.bottom() <= tile.y;
                    assert!(apart, "{count}: {tile:?} {other:?}");
                }
            }
        }
        assert!(DESK.tiles(&[], 0).is_empty());
    }
}
