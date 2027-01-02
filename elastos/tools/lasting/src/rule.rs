//! What 3.0 froze stays as it is. A change is a new package beside the old one.
//! A limit may rise and never fall.
//!
//! `scripts/lasting-check.py` tells the same from the sources, without a
//! compile. This is the word of the program itself.

use std::collections::BTreeMap;

use elastos_common::worker_load::app as pipe;
use elastos_common::{earlier_wit_interface_sha256, wit_interface_sha256, PINNED_WIT_PACKAGES};
use elastos_compute::providers::{APP_LIMITS, LINKED_INTERFACES};

use crate::shelf::Index;

/// What this version offers.
#[derive(Clone, Debug)]
pub struct Offer {
    pub interfaces: BTreeMap<String, String>,
    /// Every interface that the engine gives an app.
    pub linked: Vec<String>,
    pub limits: BTreeMap<String, u64>,
}

macro_rules! limits {
    ($($from:ident => $($name:ident)*;)*) => {
        BTreeMap::from([$($((stringify!($name).to_string(), $from::$name as u64)),*),*])
    };
}

impl Offer {
    /// The limits and interfaces that are compiled into this program.
    pub fn of_this_version() -> Self {
        let mut limits = limits! {
            elastos_frame_rules =>
                MAX_BUTTONS MAX_ACTION_BYTES MAX_BLOCKS MAX_SPANS MAX_ITEMS MAX_DEPTH
                MAX_TEXT_BYTES MAX_DOCUMENT_BYTES MAX_ANSWER_BYTES MAX_PICTURE_BYTES
                MAX_PICTURE_SIDE MAX_QUOTE_PARAGRAPHS MAX_ROWS MAX_COLUMNS MAX_OPTIONS;
            elastos_module_record =>
                MAX_DEPENDENCIES MAX_DEPENDENCY_BYTES MAX_DEPENDENCIES_BYTES;
            pipe => MAX_CALLS MAX_MESSAGE;
        };
        limits.extend(APP_LIMITS.map(|(name, limit)| (name.to_string(), limit)));
        Self {
            interfaces: PINNED_WIT_PACKAGES
                .iter()
                .map(|package| {
                    // The shelf was made with a test version, and this one still offers those
                    // files. It is made again when the agreed ones are frozen.
                    let earlier = earlier_wit_interface_sha256(package.pin_id);
                    let digest = earlier.or_else(|| wit_interface_sha256(package.pin_id));
                    let digest = digest.unwrap_or_default();
                    (package.pin_id.to_string(), digest)
                })
                .collect(),
            linked: LINKED_INTERFACES
                .iter()
                .map(|name| name.to_string())
                .collect(),
            limits,
        }
    }

    /// Everything in which this version does not keep what the shelf froze.
    pub fn breaks(&self, shelf: &Index) -> Vec<String> {
        let mut faults = Vec::new();
        for (id, digest) in shelf.interfaces.iter().chain(&shelf.promised) {
            match self.interfaces.get(id) {
                Some(now) if now == digest => {}
                Some(_) => faults.push(format!(
                    "{id} is not the file that was frozen with {}. Put it back and write the change as a new version beside it",
                    shelf.made_with
                )),
                None => faults.push(format!("{id} is gone, and apps name it")),
            }
        }
        for (name, good) in &shelf.goods {
            for call in &good.calls {
                let interface = call.split('#').next().unwrap_or_default();
                if !self.linked.iter().any(|linked| linked == interface) {
                    faults.push(format!(
                        "{name} calls {call}, and the engine does not give it"
                    ));
                }
            }
        }
        for (name, least) in &shelf.limits {
            match self.limits.get(name) {
                Some(now) if now >= least => {}
                Some(now) => faults.push(format!(
                    "the limit {name} fell from {least} to {now}. It may rise and never fall"
                )),
                None => faults.push(format!("the limit {name} is not known any more")),
            }
        }
        faults
    }
}
