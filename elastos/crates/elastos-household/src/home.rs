//! What a place needs from the program that is a person's Home. ElastOS gives
//! its own Home here; `household-try` gives a small notebook instead.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Program {
    pub command: Command,
    /// What has to stay until the command has started, such as the open file
    /// of a checked program.
    pub held: Option<Box<dyn std::any::Any + Send>>,
}

pub trait Homes: Send + Sync + 'static {
    /// Copies the parts of the program that everybody may read to `to`, so
    /// that each account of the household can use them. Answers with the
    /// program to run there. Only a start with system rights asks for this.
    fn share_program(&self, to: &Path) -> Result<PathBuf>;

    /// Makes a new Home in `folder`. From its first moment its keys are closed
    /// with this passphrase: no readable key is ever written to the disk.
    /// Nobody can open it before `first_key` is asked for.
    /// `shared` is the folder of `share_program`, if there is one.
    fn make(&self, folder: &Path, shared: Option<&Path>, passphrase: &str) -> Result<()>;

    /// Whether nobody has opened this Home yet. Until then only a browser with
    /// `first_key` can.
    fn is_new(&self, folder: &Path) -> Result<bool>;

    /// The cookie with which the browser of the person who moved in, and no
    /// other one, can be the first to open this Home on this port. It ends the
    /// one before. None: somebody has opened it already.
    fn first_key(&self, folder: &Path, port: u16) -> Result<Option<String>>;

    /// The program that runs this Home on this port of the own computer until
    /// it is told to stop (SIGTERM). It starts closed.
    fn program(&self, folder: &Path, port: u16) -> Result<Program>;

    /// Where a person starts in their Home: what follows `http://localhost:1234/`.
    fn page(&self) -> &'static str;

    /// Whether a person saves a Recovery Kit in this Home before they leave.
    fn has_recovery_kit(&self) -> bool;

    /// The parts of `folder`, relative to it, that every Home has alike. They
    /// are left out when a person takes their space along.
    fn program_parts(&self) -> Vec<PathBuf>;
}
