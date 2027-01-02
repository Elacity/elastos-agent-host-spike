//! A Home that has only the system calls and the places of a written list.
//!
//! The list is `calls.txt` and `files.txt` in this crate. It was measured with
//! `scripts/fixed-host-watch.py`. The switch is [`SWITCH`]. Without it nothing
//! here runs. With it Home binds itself before its first thread starts. Linux
//! hands the limits on to every program that Home starts, and nobody can take
//! them off again. When Linux cannot bind Home, Home does not start.
//!
//! A call that is not on the list gets the answer that Linux gives for a call
//! it does not have (`ENOSYS`): programs know that answer from older Linux
//! versions. A place that is not on the list gets "permission denied".
//!
//! The limits of a helper (`elastos-runtime`, `provider`) come on top of these.

#[cfg(any(target_os = "linux", test))]
mod calls;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod places;

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

/// The one switch. `1` binds this Home. Off when it is not set, empty or `0`.
pub const SWITCH: &str = "ELASTOS_FIXED_HOST";

/// Why Home does not start. The text is for the person who set the switch.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal(pub String);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Home did not start with {SWITCH}: {}", self.0)
    }
}

impl std::error::Error for Refusal {}

/// Whether the switch is on. A word that it does not know is a refusal, so that
/// a typing mistake never starts a Home without the limits.
fn asked(value: Option<&OsStr>) -> Result<bool, Refusal> {
    match value.map(|value| value.to_str()) {
        None | Some(Some("" | "0")) => Ok(false),
        Some(Some("1")) => Ok(true),
        Some(_) => Err(Refusal("the switch can be 1 or 0".into())),
    }
}

/// Whether this command line starts Home itself. The other commands are not
/// Home: they end by themselves, and some work on folders of a developer.
fn starts_home(first: Option<&OsStr>) -> bool {
    match first.map(|word| word.to_str()) {
        None => true,
        Some(word) => matches!(
            word,
            Some("home" | "gateway" | "serve" | "__update-controller")
        ),
    }
}

/// The first step of `elastos`: does nothing unless the switch is on.
///
/// `data` is Home's data folder and must exist. Call it while this process has
/// one thread.
pub fn enter_if_asked(data: impl FnOnce() -> std::path::PathBuf) -> Result<(), Refusal> {
    if !asked(std::env::var_os(SWITCH).as_deref())?
        || !starts_home(std::env::args_os().nth(1).as_deref())
        || in_force()
    {
        return Ok(());
    }
    enter(&data())
}

/// Whether the limits hold for this process. It asks Linux, not a setting.
#[cfg(target_os = "linux")]
pub fn in_force() -> bool {
    linux::in_force()
}

#[cfg(not(target_os = "linux"))]
pub fn in_force() -> bool {
    false
}

/// Bind this process, and all that it will start, to the list.
#[cfg(target_os = "linux")]
fn enter(data: &Path) -> Result<(), Refusal> {
    linux::enter(data)
}

#[cfg(not(target_os = "linux"))]
fn enter(_data: &Path) -> Result<(), Refusal> {
    Err(Refusal(
        "only a Home on Linux can be bound to the list".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_until_somebody_sets_it() {
        let asked = |word: &str| asked(Some(OsStr::new(word)));
        assert_eq!(super::asked(None), Ok(false));
        assert_eq!((asked(""), asked("0")), (Ok(false), Ok(false)));
        assert_eq!(asked("1"), Ok(true));
        for word in ["yes", "on", "true", "2", " 1"] {
            assert!(
                asked(word).is_err(),
                "{word:?} must not start an unbound Home"
            );
        }
    }

    #[test]
    fn only_the_commands_that_start_home_are_bound() {
        assert!(starts_home(None));
        for word in ["home", "gateway", "serve", "__update-controller"] {
            assert!(starts_home(Some(OsStr::new(word))), "{word}");
        }
        for word in ["capsule", "update", "--version", "setup"] {
            assert!(!starts_home(Some(OsStr::new(word))), "{word}");
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn another_system_refuses_and_never_starts_unbound() {
        let refusal = enter(Path::new("/")).unwrap_err().to_string();
        assert!(refusal.contains("only a Home on Linux"), "{refusal}");
        assert!(!in_force());
    }
}
