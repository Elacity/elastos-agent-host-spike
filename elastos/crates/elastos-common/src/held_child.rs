//! A child program that a confined helper can stop.
//!
//! The Linux confinement plan lets a helper signal nothing, since a filter
//! cannot tell the helper's own child from Home. So the child asks the kernel
//! to kill it when the thread that started it ends, and that thread lives
//! until the child is let go. Elsewhere this is an ordinary child.
//!
//! This file uses the standard library only: helpers without this crate
//! include it by its path.

use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command};

#[derive(Debug)]
pub struct HeldChild {
    child: Child,
    /// Dropping it ends the thread that started the child, and so the child.
    #[cfg(target_os = "linux")]
    hold: Option<std::sync::mpsc::Sender<()>>,
}

impl HeldChild {
    #[cfg(not(target_os = "linux"))]
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        Ok(Self {
            child: command.spawn()?,
        })
    }

    #[cfg(target_os = "linux")]
    pub fn spawn(mut command: Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        const PR_SET_PDEATHSIG: i32 = 1;
        const SIGKILL: std::ffi::c_ulong = 9;
        unsafe {
            command.pre_exec(|| {
                if prctl(PR_SET_PDEATHSIG, SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let (hold, held) = std::sync::mpsc::channel::<()>();
        let (started, child) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("child-holder".into())
            .spawn(move || {
                let result = command.spawn();
                let running = result.is_ok();
                if started.send(result).is_ok() && running {
                    let _ = held.recv();
                }
            })?;
        let child = child
            .recv()
            .map_err(|_| io::Error::other("the child's holder ended"))??;
        Ok(Self {
            child,
            hold: Some(hold),
        })
    }

    /// Stops the child, whether or not this program may send it a signal.
    pub fn kill(&mut self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if self.child.kill().is_err() {
            self.hold = None;
        }
        #[cfg(not(target_os = "linux"))]
        self.child.kill()?;
        Ok(())
    }
}

impl Deref for HeldChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for HeldChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}
