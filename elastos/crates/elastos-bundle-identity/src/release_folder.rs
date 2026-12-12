//! Manifest-free release support naming through the capsule identity walk.

use std::path::Path;

use super::{collect_entries, encode_entries, Budget, LabCid, Refusal, Tally};

/// Name a release folder with the bundle walk and encoder. Release support
/// folders can carry native files without a capsule manifest.
pub fn folder_cid_within(folder: &Path, budget: Budget) -> Result<LabCid, Refusal> {
    let mut tally = Tally::new(budget);
    let entries = collect_entries(folder, &mut |_, _| {}, &mut tally)?;
    tally.finish()?;
    encode_entries(&entries)
}
