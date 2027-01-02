//! The rights of the computer's system: what the start does with them, and how
//! it gives them up for good.
//!
//! A start with system rights gives each place an account of its own and then
//! takes an ordinary account itself. Nothing in the household asks for system
//! rights later: the places for people who come later are ready before that.

use anyhow::{ensure, Context as _, Result};
use nix::unistd::{Gid, Uid};
use serde::{Deserialize, Serialize};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// The first account number that a household uses. systemd leaves 60578 to
/// 61183 free, and macOS gives people numbers from 501 on.
pub const FIRST: u32 = 60600;

/// An account of the system without a name, only for one part of a household.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account(pub u32);

impl Account {
    /// The account of the door and, later, of the start itself.
    pub fn of_the_door(first: u32) -> Self {
        Self(first)
    }

    pub fn of_place(first: u32, place: u8) -> Self {
        Self(first + u32::from(place))
    }

    /// Refuses a number that somebody on this computer already has.
    pub fn is_free(self) -> Result<()> {
        let taken = nix::unistd::User::from_uid(Uid::from_raw(self.0))?
            .map(|user| user.name)
            .or(nix::unistd::Group::from_gid(Gid::from_raw(self.0))?.map(|group| group.name));
        ensure!(
            taken.is_none(),
            "account number {} already belongs to {}. Choose other numbers with --first-account",
            self.0,
            taken.unwrap_or_default()
        );
        Ok(())
    }

    /// Gives a folder or file that the start made to this account.
    pub fn owns(self, path: &std::path::Path) -> Result<()> {
        std::os::unix::fs::lchown(path, Some(self.0), Some(self.0))
            .with_context(|| format!("cannot give {} to its account", path.display()))
    }

    /// A program that has only this account from its first moment, and that no
    /// other program can give more rights to.
    pub fn runs(self, command: &mut Command) {
        // The standard library also drops the groups of the system account.
        command.gid(self.0).uid(self.0);
        #[cfg(target_os = "linux")]
        // SAFETY: the closure makes one system call and touches no memory.
        unsafe {
            command.pre_exec(|| Ok(nix::sys::prctl::set_no_new_privs()?));
        }
    }

    /// The start itself becomes this account. There is no way back.
    pub fn becomes(self) -> Result<()> {
        ensure!(has_system_rights(), "there are no system rights to give up");
        self.set().context("cannot give up the system rights")?;
        self.confirm()
    }

    #[cfg(target_os = "linux")]
    fn set(self) -> Result<()> {
        let (user, group) = (Uid::from_raw(self.0), Gid::from_raw(self.0));
        nix::unistd::setgroups(&[])?;
        nix::unistd::setresgid(group, group, group)?;
        nix::unistd::setresuid(user, user, user)?;
        nix::sys::prctl::set_no_new_privs()?;
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    fn set(self) -> Result<()> {
        // SAFETY: a length of 0 means that the list is not read.
        let dropped = unsafe { libc::setgroups(0, std::ptr::null()) };
        ensure!(dropped == 0, std::io::Error::last_os_error());
        nix::unistd::setgid(Gid::from_raw(self.0))?;
        nix::unistd::setuid(Uid::from_raw(self.0))?;
        Ok(())
    }

    /// This program has this account, in each of its threads, and cannot get
    /// the system rights back.
    pub fn confirm(self) -> Result<()> {
        ensure!(
            self.0 != 0,
            "the account of the system is no ordinary account"
        );
        let mine = nix::unistd::getuid().as_raw() == self.0
            && nix::unistd::geteuid().as_raw() == self.0
            && nix::unistd::getgid().as_raw() == self.0
            && nix::unistd::getegid().as_raw() == self.0;
        ensure!(mine, "this program does not have account {}", self.0);
        ensure!(
            nix::unistd::seteuid(Uid::from_raw(0)).is_err()
                && nix::unistd::setuid(Uid::from_raw(0)).is_err(),
            "this program can take the system rights back"
        );
        #[cfg(target_os = "linux")]
        self.confirm_threads()?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn confirm_threads(self) -> Result<()> {
        for thread in std::fs::read_dir("/proc/self/task")? {
            // A thread that has ended since the list was read has no rights.
            let Ok(status) = std::fs::read_to_string(thread?.path().join("status")) else {
                continue;
            };
            self.confirm_status(&status)?;
        }
        Ok(())
    }

    /// One `/proc/<pid>/status`: four times this account, and no single right.
    #[cfg(any(target_os = "linux", test))]
    fn confirm_status(self, status: &str) -> Result<()> {
        let row = |name: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .with_context(|| format!("the system does not say {name}"))
        };
        for name in ["Uid:", "Gid:"] {
            let same = row(name)?
                .split_whitespace()
                .all(|n| n == self.0.to_string());
            ensure!(same, "a thread still has another account");
        }
        ensure!(
            row("Groups:")?
                .split_whitespace()
                .all(|n| n == self.0.to_string()),
            "a thread still belongs to a group of the system"
        );
        for name in ["CapInh:", "CapPrm:", "CapEff:", "CapAmb:"] {
            let none = row(name)?.trim().bytes().all(|b| b == b'0');
            ensure!(none, "a thread still has a right of the system");
        }
        Ok(())
    }
}

/// Whether this program was started with the rights of the system.
pub fn has_system_rights() -> bool {
    nix::unistd::geteuid().is_root()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWERED: &str = "Name:\telastos\nUid:\t60600\t60600\t60600\t60600\nGid:\t60600\t60600\t60600\t60600\nGroups:\t \nNoNewPrivs:\t1\nCapInh:\t0000000000000000\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nCapBnd:\t000001ffffffffff\nCapAmb:\t0000000000000000\n";

    #[test]
    fn one_right_that_is_left_is_found() {
        Account(60600).confirm_status(LOWERED).unwrap();
        for (from, to) in [
            ("60600\t60600\nGid", "0\t60600\nGid"),
            ("60600\t60600\nGroups", "60600\t0\nGroups"),
            ("Groups:\t ", "Groups:\t0 27 "),
            ("CapEff:\t0000000000000000", "CapEff:\t0000000000000001"),
            ("CapPrm:\t0000000000000000", "CapPrm:\t0000000000000080"),
            ("CapInh:\t0000000000000000", "CapInh:\t0000000000000080"),
            ("CapAmb:\t0000000000000000", "CapAmb:\t0000000000000080"),
            ("CapEff", "CapElse"),
        ] {
            let left = LOWERED.replace(from, to);
            assert_ne!(left, LOWERED);
            assert!(Account(60600).confirm_status(&left).is_err(), "{to}");
        }
        assert!(Account(60601).confirm_status(LOWERED).is_err());
    }

    #[test]
    fn an_ordinary_program_cannot_say_that_it_gave_rights_up() {
        assert!(!has_system_rights(), "run the tests without system rights");
        let error = Account(FIRST).becomes().unwrap_err().to_string();
        assert!(error.contains("no system rights"), "{error}");
        assert!(Account(FIRST).confirm().is_err());
        assert!(Account(0).confirm().is_err());
        // The account that runs this test passes: it cannot get them back.
        let own = nix::unistd::getuid().as_raw();
        if own == nix::unistd::getgid().as_raw() && cfg!(not(target_os = "linux")) {
            Account(own).confirm().unwrap();
        }
    }

    #[test]
    fn a_number_that_somebody_has_is_refused() {
        let own = Account(nix::unistd::getuid().as_raw());
        assert!(own.is_free().is_err());
    }
}
