//! What Home's page and its desktop view say to each other.
//!
//! The view is a sealed app. It decides what is on the desktop: which windows
//! there are and where they stand, what is in the Dock, what a search finds.
//! Home's page has the passkey, the drawing surfaces and the input. It draws a
//! [`Scene`], tells the view what a person did, and does the few things a view
//! may want ([`Want`]). Both sides check with this code, and Home's Runtime
//! checks once more between them. docs/HOME_DESK.md is the contract in words.
//!
//! No address, session, key or launch route is part of any of these types. A
//! start value of an app is a number here; only the page knows what it stands
//! for.

mod check;
mod kept;
mod scene;
mod told;

pub use check::*;
pub use kept::*;
pub use scene::*;
pub use told::*;

/// The interface package that carries a scene, as a manifest names it.
pub const PIN: &str = "elastos:home-view@0.1";

/// A whole number of CSS pixels, seen from the upper left corner of the area
/// below the bar.
pub type Px = i32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: Px,
    pub y: Px,
    pub w: Px,
    pub h: Px,
}

impl Rect {
    pub fn new(x: Px, y: Px, w: Px, h: Px) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> Px {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(&self) -> Px {
        self.y.saturating_add(self.h)
    }
}
