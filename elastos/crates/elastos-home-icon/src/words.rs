//! Every sentence that a person reads, in one place: the sign in the menu bar
//! or tray, and the page, show the same words.

use serde::Serialize;

use crate::install::Step;

/// What stopped something. The exact reason, where there is one, stands in the
/// log only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    NoMaker,
    NoAnswer(String),
    NotFromMaker(String),
    OtherComputer,
    OldLinux(String),
    NoLandlock(String),
    DiskFull,
    Folder(String),
    NotPlaced(String),
    NotSettled(String),
    /// Home is in its place; its protected files are not checked yet.
    NotChecked(String),
    NoParts(String),
    Managed,
    /// Another program has the place where Home shows its page.
    PlaceTaken(String),
    NotStarted(String),
    StoppedAgain(String),
    NotStopped(String),
    NotRemoved(String),
    RemovalPaused(String),
    FolderGone(String),
}

impl Trouble {
    /// What Home itself said when it did not start.
    pub fn from_start(said: String) -> Self {
        if said.contains("8090") && said.contains("in use") {
            Self::PlaceTaken(said)
        } else if said.contains("free disk space") || said.contains("free space") {
            Self::DiskFull
        } else if said.contains("Managed Home") {
            Self::Managed
        } else {
            Self::NotStarted(said)
        }
    }

    pub fn exact(&self) -> &str {
        match self {
            Self::NoAnswer(why)
            | Self::NotFromMaker(why)
            | Self::OldLinux(why)
            | Self::NoLandlock(why)
            | Self::Folder(why)
            | Self::NotPlaced(why)
            | Self::NotSettled(why)
            | Self::NotChecked(why)
            | Self::NoParts(why)
            | Self::PlaceTaken(why)
            | Self::NotStarted(why)
            | Self::StoppedAgain(why)
            | Self::NotStopped(why)
            | Self::RemovalPaused(why)
            | Self::NotRemoved(why)
            | Self::FolderGone(why) => why,
            Self::NoMaker | Self::OtherComputer | Self::DiskFull | Self::Managed => "",
        }
    }

    /// What "Try again" does. Empty where trying again cannot help.
    pub fn again(&self, installed: bool) -> &'static str {
        match self {
            Self::NoMaker | Self::OtherComputer | Self::Managed => "",
            Self::OldLinux(_) | Self::NoLandlock(_) => "",
            Self::NotStopped(_) => "stop",
            Self::NotRemoved(_) | Self::FolderGone(_) | Self::RemovalPaused(_) => "remove",
            _ if installed => "start",
            _ => "install",
        }
    }

    pub fn words(&self) -> [&str; 2] {
        match self {
            Self::NoMaker => [
                "This copy cannot install Home",
                "It is not complete. Get ElastOS Home again from its website, and open that one.",
            ],
            Self::NoAnswer(_) => [
                "The website of Home does not answer",
                "Nothing was changed. Look whether this computer is online, then try again.",
            ],
            Self::NotFromMaker(_) => [
                "This Home is not from its maker",
                "The signature does not fit, so nothing was installed. Try again later. If it stays like this, get ElastOS Home again from its website.",
            ],
            Self::OtherComputer => [
                "Home is not ready for this computer yet",
                "It runs on every Mac with an Apple chip, and on Linux.",
            ],
            Self::OldLinux(_) => [
                "Home needs a newer Linux",
                "It runs on Linux 6.2 or newer. Nothing was changed. Update Linux on this computer and start the computer again, then open ElastOS Home.",
            ],
            Self::NoLandlock(_) => [
                "Home needs Landlock",
                "Linux on this computer started without it. Nothing was changed. Add landlock to the lsm= list in the start options of Linux and start this computer again, then open ElastOS Home.",
            ],
            Self::DiskFull => [
                "This computer is nearly full",
                "Home needs more room. Make some room on this computer, then try again.",
            ],
            Self::Folder(_) => [
                "Home cannot use its folder",
                "Somebody else can write there, or it is not yours. Nothing was changed.",
            ],
            Self::NotPlaced(_) => [
                "Home could not be put in its place",
                "What was there before is unchanged. Try again.",
            ],
            Self::NotSettled(_) => [
                "Home is installed. Its icon is missing.",
                "Select Try again to add the icon to your apps and start Home. Your files stay in place.",
            ],
            Self::NotChecked(_) => [
                "Home is in its place, but not ready yet",
                "The check of your protected files did not finish, so Home does not start yet. Your files were not deleted. Try again.",
            ],
            Self::NoParts(_) => [
                "Home could not get all its parts",
                "What is already here stays. Some connections in offices, schools and hotels do not let Home through. Use another one, for example your phone's, then try again.",
            ],
            Self::Managed => [
                "An administrator looks after this Home",
                "It was set up for the whole computer. Ask that person to start it.",
            ],
            Self::PlaceTaken(_) => [
                "Another program is in Home's place",
                "Perhaps a second Home runs on this computer, or a program for developers. Close it, then try again.",
            ],
            Self::NotStarted(_) => [
                "Home did not start",
                "Your files and people are safe. Try again.",
            ],
            Self::StoppedAgain(_) => [
                "Home stopped by itself, more than once",
                "Your files and people are safe. Try again, or start this computer again.",
            ],
            Self::NotStopped(_) => [
                "Home did not stop",
                "Try again. If it stays like this, start this computer again.",
            ],
            Self::RemovalPaused(next) => ["Home is still here", next],
            Self::NotRemoved(_) => [
                "Home was not removed completely",
                "Check what remains in your Home folder before you try again.",
            ],
            Self::FolderGone(_) => [
                "Home was not removed completely",
                "Your Home folder is gone. Try again to finish removing Home from this computer.",
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Nothing is installed yet.
    New,
    Installing,
    Stopped,
    Starting,
    Running,
    Updating,
    Stopping,
    Trouble,
    Removing,
    Removed,
}

pub const PHASES: [Phase; 10] = [
    Phase::New,
    Phase::Installing,
    Phase::Stopped,
    Phase::Starting,
    Phase::Running,
    Phase::Updating,
    Phase::Stopping,
    Phase::Trouble,
    Phase::Removing,
    Phase::Removed,
];

/// The heading and the sentence below it.
pub fn of_phase(phase: Phase) -> [&'static str; 2] {
    match phase {
        Phase::New => [
            "Your own Home.\nOn your own computer.",
            "Your files, your people, your AI. Nobody else holds the key.",
        ],
        Phase::Installing => ["Home is moving in", "You can go on with something else."],
        Phase::Stopped => [
            "Home is stopped",
            "Nobody can reach it, and you cannot open it.",
        ],
        Phase::Starting => [
            "Home is starting",
            "If this takes too long, select Stop Home. Then start Home again.",
        ],
        Phase::Running => ["Home is running", "It opens in your browser."],
        Phase::Updating => [
            "Home is getting its new version",
            "It comes back by itself.",
        ],
        Phase::Stopping => ["Home is stopping", "It puts everything away first."],
        Phase::Trouble => ["", ""],
        Phase::Removing => [
            "Home is being removed",
            "Leave this computer on for a moment.",
        ],
        Phase::Removed => ["Home is removed", "You can close this page."],
    }
}

pub fn of_step(step: Step) -> &'static str {
    match step {
        Step::Check => "Checking who made it",
        Step::Get => "Getting Home",
        Step::Place => "Putting Home in its place",
        Step::Parts => "Getting its apps",
    }
}

/// The download was opened, and Home came with its command before.
pub const HERE_ALREADY: [&str; 2] = [
    "Your Home is here already",
    "Press Install, and it gets its own icon on this computer. Everything in it stays as it is.",
];
pub const AGAIN: &str = "Home stopped by itself and is starting again";
pub const MINE_STAYS: &str = "Your files, your apps, your name, your people and your wallets are still on this computer. When you install Home again, it goes on where it was.";
pub const OPEN_FOR_UPDATE: &str = "Open Home";
pub const INTERRUPTED: &str =
    "An install or update was interrupted. Run the Home installer again to restore it, then try again.";
pub const DISK_FULL: &str =
    "The disk is full. Delete something that you no longer need, then try to remove Home again.";
pub const INSTALL_CUT_OFF: &str = "An installation was interrupted. Close ElastOS Home and open it again. Select Install, then remove Home.";
pub const ALL_GONE: &str = "Everything that was in it is gone from this computer.";

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Words that no person should have to know.
    pub fn plain(text: &str) {
        let lower = text.to_lowercase();
        for word in [
            "internet",
            "network",
            "carrier",
            "terminal",
            "runtime",
            "daemon",
            "localhost",
            "port ",
            "process",
            "gateway",
            "install.sh",
            "passkey required",
        ] {
            assert!(!lower.contains(word), "“{word}” in: {text}");
        }
        let words: Vec<_> = text.split(|c: char| !c.is_alphanumeric()).collect();
        assert!(!words.contains(&"DID") && !words.contains(&"PID"), "{text}");
    }

    #[test]
    fn every_sentence_is_plain_and_none_is_missing() {
        let why = || "SHA-256 differs on port 4433".to_owned();
        let all = [
            Trouble::NoMaker,
            Trouble::NoAnswer(why()),
            Trouble::NotFromMaker(why()),
            Trouble::OtherComputer,
            Trouble::OldLinux(why()),
            Trouble::NoLandlock(why()),
            Trouble::DiskFull,
            Trouble::Folder(why()),
            Trouble::NotPlaced(why()),
            Trouble::NotSettled(why()),
            Trouble::NotChecked(why()),
            Trouble::NoParts(why()),
            Trouble::Managed,
            Trouble::PlaceTaken(why()),
            Trouble::NotStarted(why()),
            Trouble::StoppedAgain(why()),
            Trouble::NotStopped(why()),
            Trouble::NotRemoved(why()),
            Trouble::RemovalPaused(INTERRUPTED.into()),
            Trouble::FolderGone(why()),
        ];
        for trouble in &all {
            for text in trouble.words() {
                assert!(!text.is_empty() && !text.contains("4433"), "{trouble:?}");
                plain(text);
            }
        }
        for phase in PHASES {
            for text in of_phase(phase) {
                assert!(!text.is_empty() || phase == Phase::Trouble);
                plain(text);
            }
        }
        for step in [Step::Check, Step::Get, Step::Place, Step::Parts] {
            plain(of_step(step));
        }
        for text in [
            AGAIN,
            MINE_STAYS,
            ALL_GONE,
            OPEN_FOR_UPDATE,
            HERE_ALREADY[0],
            HERE_ALREADY[1],
        ] {
            plain(text);
        }
    }

    #[test]
    fn what_home_says_at_a_failed_start_gets_its_plain_sentence() {
        let taken = "Port 8090 is in use, perhaps by another Home on this computer.";
        assert!(matches!(
            Trouble::from_start(taken.into()),
            Trouble::PlaceTaken(_)
        ));
        let full = "Home needs more free disk space. Free some disk space and run it again.";
        assert_eq!(Trouble::from_start(full.into()), Trouble::DiskFull);
        let managed = "Managed Home requires the ElastOS system service.";
        assert_eq!(Trouble::from_start(managed.into()), Trouble::Managed);
        assert!(matches!(
            Trouble::from_start("x".into()),
            Trouble::NotStarted(_)
        ));
    }
}
