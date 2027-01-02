//! Browser keeps its files among a person's own folders, in `BrowserProfiles/default`. Here alone it is decided whose a
//! file there is: one with a name of [`KEPT`] is Browser's, and everything else is the person's, with the folders too.
//!
//! `library_target_by_name`, where Library works out every path, asks [`is_browsers`]. So nothing of Browser's is
//! opened, made, replaced, moved, packed or published through Library, also not with a folder around it. The one rule
//! for apps, `agents_area_refusal`, asks [`is_one`] and [`is_around`]. The lists ask [`left_out`] for what they do not show.

use crate::provider_resource::folds_to_segment;
use elastos_common::localhost::rooted_localhost_uri;
use std::path::{Path, PathBuf};

/// On a Mac's disk `browserprofiles` is the same folder, so names are read as [`folds_to_segment`] does.
const FOLDER: &str = "browserprofiles";
const PART: &str = "default";
pub(crate) const KEPT: [&str; 4] = [
    "profile.ext4",
    "profile.ext4.lifetime.lock",
    "profile.ext4.sealing",
    "choice.json",
];

/// The names below a person's folder, or an agent's, in an address, however it is spelled: a disk drops empty parts
/// and dots.
fn below_the_person(address: &str) -> Vec<String> {
    let rooted = rooted_localhost_uri(address).unwrap_or_default();
    let roots = ["localhost://Users/", "localhost://UsersAI/"];
    let names = roots.iter().find_map(|root| rooted.strip_prefix(root));
    let names = names.unwrap_or("").split('/');
    let names = names.filter(|it| !matches!(*it, "" | "."));
    names.skip(1).map(str::to_owned).collect()
}

/// Whether this is the address of a file of Browser's, or lies below one: a folder in its place would keep Browser out.
pub(crate) fn is_one(address: &str) -> bool {
    match below_the_person(address).as_slice() {
        [folder, part, name, ..] => {
            folds_to_segment(folder, FOLDER) && folds_to_segment(part, PART) && is_kept(name)
        }
        _ => false,
    }
}

/// Whether this is the address of one of the two folders around them.
pub(crate) fn is_around(address: &str) -> bool {
    match below_the_person(address).as_slice() {
        [folder] => folds_to_segment(folder, FOLDER),
        [folder, part] => folds_to_segment(folder, FOLDER) && folds_to_segment(part, PART),
        _ => false,
    }
}

/// The same for Library, which knows the place on the disk too: a folder of the person's that is there already can have
/// such a name, and the link that Home left is Home's.
pub(super) fn is_browsers(address: &str, path: &Path) -> bool {
    let is_a_folder = || {
        let deeper = below_the_person(address).len().saturating_sub(3);
        let place = path.ancestors().nth(deeper);
        place.is_some_and(|it| it.symlink_metadata().is_ok_and(|it| it.is_dir()))
    };
    is_one(address) && !is_a_folder() || is_around(address) && is_homes_link(path)
}

fn is_kept(name: &str) -> bool {
    KEPT.iter().any(|kept| folds_to_segment(name, kept))
}

/// What no list of the person's things shows: Home's own folders, Browser's files, and the folders around those while
/// nothing of the person's is in them. `folder` is the place of `address` on the disk, and `name` is in it.
pub(super) fn left_out(address: &str, folder: &Path, name: &str) -> bool {
    let (it, child) = (folder.join(name), format!("{address}/{name}"));
    let holds_browsers_alone = || match below_the_person(&child).as_slice() {
        [name] if matches!(name.as_str(), ".AppData" | ".Trash") => true,
        [_] => is_around(&child) && holds_only_browsers(&it),
        _ => is_around(&child) && is_part(&it),
    };
    is_browsers(&child, &it) || holds_browsers_alone()
}

/// Whether nothing of the person's is in the folder around Browser's part, or Home's own link stands here.
pub(crate) fn holds_only_browsers(folder: &Path) -> bool {
    is_homes_link(folder)
        || holds_only(folder, |name, it| {
            folds_to_segment(name, PART) && is_part(it)
        })
}

fn is_part(folder: &Path) -> bool {
    let is_file = |it: &Path| it.symlink_metadata().is_ok_and(|it| it.is_file());
    holds_only(folder, |name, it| is_kept(name) && is_file(it))
}

/// There is something, and all of it fits. What cannot be read is not known to be Browser's.
fn holds_only(folder: &Path, fits: impl Fn(&str, &Path) -> bool) -> bool {
    let Ok(found) = std::fs::read_dir(folder) else {
        return false;
    };
    let mut some = false;
    for entry in found {
        let Ok(entry) = entry else {
            return false;
        };
        let name = entry.file_name();
        match name.to_str() {
            Some(".DS_Store") => {}
            Some(name) if fits(name, &entry.path()) => some = true,
            _ => return false,
        }
    }
    some
}

/// On Linux Browser's machine opens the disk beside `Users`, and Home leaves a link here. Another link is the person's.
fn is_homes_link(link: &Path) -> bool {
    link.read_link().is_ok_and(|to| {
        let there: PathBuf = to.iter().skip_while(|part| *part == "..").collect();
        let place = there.strip_prefix("browser-profiles");
        to.starts_with("..")
            && place.is_ok_and(|place| place.starts_with("Users") && link.ends_with(place))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_resource::agents_area_refusal;

    #[test]
    fn no_app_reaches_a_file_that_browser_keeps_however_it_is_spelled() {
        let part = "localhost://Users/person-ada/BrowserProfiles/default";
        for name in KEPT {
            for address in [
                format!("{part}/{name}"),
                format!("{part}//{name}"),
                format!("localhost://Users/self/BrowserProfiles//./default/{name}"),
                format!("localhost://Users/self/browserprofiles/DEFAULT/{name}"),
                format!("{part}/{name}/below"),
            ] {
                for operation in ["read", "write", "delete", "stat"] {
                    let refused = agents_area_refusal(&address, operation);
                    assert!(refused.is_some(), "{operation} {address}");
                }
            }
        }
        // A folder around them can be looked at, and not taken away.
        for folder in [part, "localhost://Users/self/BrowserProfiles/"] {
            assert!(agents_area_refusal(folder, "list").is_none(), "{folder}");
            assert!(agents_area_refusal(folder, "delete").is_some(), "{folder}");
        }
        // What the person has beside them, or somewhere else with such a name, is theirs to give.
        for own in [
            "localhost://Users/self/BrowserProfiles/plan.txt",
            "localhost://Users/self/BrowserProfiles/default/plan.txt",
            "localhost://Users/self/Documents/BrowserProfiles/default/choice.json",
        ] {
            assert!(agents_area_refusal(own, "delete").is_none(), "{own}");
        }
    }
}
