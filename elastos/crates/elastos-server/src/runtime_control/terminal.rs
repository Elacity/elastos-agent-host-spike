#[cfg(unix)]
struct SavedTermios(libc::termios);

#[cfg(windows)]
struct SavedTermios;

#[cfg(unix)]
fn enable_host_raw_mode() -> Option<SavedTermios> {
    unsafe {
        let mut original: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(libc::STDIN_FILENO, &mut original) != 0 {
            return None;
        }

        let saved = SavedTermios(original);
        let mut raw = original;

        raw.c_iflag &= !(libc::ICRNL
            | libc::IXON
            | libc::BRKINT
            | libc::INPCK
            | libc::ISTRIP
            | libc::IXOFF
            | libc::INLCR
            | libc::IGNCR
            | libc::PARMRK);
        raw.c_oflag &= !libc::OPOST;
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN);
        // Keep ISIG so Ctrl+C generates SIGINT even in raw mode.
        raw.c_cflag &= !(libc::CSIZE | libc::PARENB);
        raw.c_cflag |= libc::CS8;
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;

        if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) != 0 {
            return None;
        }

        Some(saved)
    }
}

#[cfg(windows)]
fn enable_host_raw_mode() -> Option<SavedTermios> {
    None
}

#[cfg(unix)]
fn restore_host_terminal(saved: SavedTermios) {
    unsafe {
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &saved.0);
    }
}

#[cfg(windows)]
fn restore_host_terminal(_saved: SavedTermios) {}

/// Public wrapper for raw mode — used by run_cmd, chat_cmd, and home_cmd.
/// Returns a guard that restores the terminal on drop.
pub fn enable_host_raw_mode_pub() -> Option<TermiosGuard> {
    enable_host_raw_mode().map(|s| TermiosGuard(Some(s)))
}

pub struct TermiosGuard(Option<SavedTermios>);

impl Drop for TermiosGuard {
    fn drop(&mut self) {
        if let Some(saved) = self.0.take() {
            restore_host_terminal(saved);
        }
    }
}
