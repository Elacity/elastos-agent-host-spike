//! The part of an installed Home that is not the one of its signed release.
//!
//! A refusal says what differs, for somebody who repairs Home. Whoever only
//! starts Home reads this first: which part it is, and what to do about it. It
//! is added as the outer context of the refusal, which stays below it.

use std::path::Path;

/// What Home found where the part should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Changed,
    Missing,
    /// A look that failed says nothing about the part.
    Unread,
    /// Home wanted to put it right. That can also be a note or a kept archive
    /// beside it, so it does not say that the part was changed.
    NotReady,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    /// `elastos setup` fetches what every Home has.
    Setup,
    /// Setup fetches another part only when it is named.
    SetupWith,
    /// The part comes with the installer, not with setup.
    Installer,
    /// No release hands out this part.
    AskForHelp,
    /// Home has just tried to fetch it.
    Online,
    /// The start of Home compares its apps and puts them back.
    StartAgain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangedPart {
    name: String,
    found: Found,
    next: Next,
}

/// The bytes were read, and they are not the signed ones.
#[derive(Debug)]
pub(crate) struct Differs(pub(crate) std::borrow::Cow<'static, str>);

impl std::fmt::Display for Differs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Differs {}

impl Differs {
    pub(crate) fn check(same: bool, said: &'static str) -> Result<(), Self> {
        same.then_some(()).ok_or(Self(said.into()))
    }
}

impl ChangedPart {
    /// A part from the release's list, found at `path`. `every_home` says whether
    /// setup installs it without being asked.
    pub(crate) fn listed(
        name: &str,
        path: &Path,
        info: Option<&crate::setup::PlatformInfo>,
        every_home: bool,
        error: &anyhow::Error,
    ) -> Self {
        let strategy = info.and_then(|info| info.strategy.as_deref());
        let next = match strategy {
            Some("source-build" | "local-copy") => Next::AskForHelp,
            _ if every_home => Next::Setup,
            _ => Next::SetupWith,
        };
        Self::at(name, path, error, next)
    }

    /// Home's own program.
    pub(crate) fn program(path: &Path, error: &anyhow::Error) -> Self {
        Self::at("elastos", path, error, Next::Installer)
    }

    /// The list of all other parts.
    pub(crate) fn list(path: &Path, error: &anyhow::Error) -> Self {
        Self::at("components.json", path, error, Next::Setup)
    }

    /// A part that the start wanted to put right and could not fetch.
    pub(crate) fn not_fetched(name: &str, path: &Path) -> Self {
        Self {
            name: name.to_owned(),
            found: if gone(path) {
                Found::Missing
            } else {
                Found::NotReady
            },
            next: Next::Online,
        }
    }

    /// An app of the release whose folder is not the signed one, at its launch.
    pub(crate) fn app(name: &str, error: &anyhow::Error) -> Option<Self> {
        use crate::bundle_admission::BundleRefusal;
        let refused = match error.downcast_ref::<crate::setup::CapsuleAdmissionRefused>() {
            Some(refused) => refused.0.downcast_ref::<BundleRefusal>(),
            None => error.downcast_ref::<BundleRefusal>(),
        };
        let mut cause = refused?;
        while let BundleRefusal::Requirement { refusal, .. } = cause {
            cause = refusal;
        }
        let (name, found) = match cause {
            BundleRefusal::Part { name, why } => {
                elastos_module_record::check_dependency_name(name).ok()?;
                let found = match why {
                    crate::bundle_admission::PartRefusal::Missing => Found::Missing,
                    _ => Found::Changed,
                };
                (name.as_str(), found)
            }
            _ if cause.code() == "bundle_cid_mismatch" => (name, Found::Changed),
            _ => return None,
        };
        Some(Self {
            name: name.to_owned(),
            found,
            next: Next::StartAgain,
        })
    }

    fn at(name: &str, path: &Path, error: &anyhow::Error, next: Next) -> Self {
        let found = if error.is::<Differs>() {
            Found::Changed
        } else if gone(path) {
            Found::Missing
        } else {
            Found::Unread
        };
        Self {
            name: name.to_owned(),
            found,
            next,
        }
    }
}

fn gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

impl std::fmt::Display for ChangedPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = &self.name;
        let next = match self.next {
            Next::Setup => say!("cli.close_home_run_setup").to_string(),
            Next::SetupWith => format!(say!("cli.close_home_run_setup_with"), name = name),
            Next::Installer => say!("cli.close_home_and_start_it_again_installer").to_string(),
            Next::AskForHelp => say!("cli.keep_the_installation_files_and_ask").to_string(),
            Next::StartAgain => say!("cli.close_home_then_start_it_again_part").to_string(),
            Next::Online => say!("cli.home_could_not_fetch_it_again_start").to_string(),
        };
        // One sentence holds the name and what comes next, so that the page can
        // say both in the person's language.
        match self.found {
            Found::Changed => {
                write!(
                    f,
                    say!("cli.a_part_of_home_was_changed"),
                    name = name,
                    next = next
                )
            }
            Found::Missing => {
                write!(
                    f,
                    say!("cli.a_part_of_home_is_missing"),
                    name = name,
                    next = next
                )
            }
            Found::Unread => {
                write!(
                    f,
                    say!("cli.home_could_not_check_a_part"),
                    name = name,
                    next = next
                )
            }
            Found::NotReady => {
                write!(
                    f,
                    say!("cli.a_part_of_home_is_not_ready"),
                    name = name,
                    next = next
                )
            }
        }
    }
}

impl std::error::Error for ChangedPart {}
