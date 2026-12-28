//! Connections that Runtime opens for a program whose box refuses `connect`.
//!
//! A Linux filter sees that a program connects, but not where to. So the
//! program names one of Runtime's own sockets on a private channel, and Runtime
//! sends it the open connection. Any other name gets no connection.
use rustix::net::{
    recvmsg, sendmsg, socketpair, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage,
    RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
};
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// Runtime's end and the program's end. Both close at `exec`.
fn channel() -> io::Result<(OwnedFd, OwnedFd)> {
    Ok(socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?)
}

/// Runtime's side: hand out connections to `sockets` until the program ends.
/// The answer is the program's end; nobody else may hold a copy of it.
pub fn serve(sockets: Vec<PathBuf>) -> io::Result<OwnedFd> {
    let (ours, theirs) = channel()?;
    std::thread::Builder::new()
        .name("handed-sockets".into())
        .spawn(move || hand_out(ours, &sockets))?;
    Ok(theirs)
}

/// Answer until the program's end is closed.
fn hand_out(channel: OwnedFd, sockets: &[PathBuf]) {
    // A socket's name is at most 107 bytes. A longer one is cut and matches none.
    let mut asked = [0; 128];
    loop {
        let name = match rustix::io::read(&channel, &mut asked[..]) {
            Ok(0) => return,
            Ok(size) => &asked[..size],
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
        };
        let opened = sockets
            .iter()
            .find(|socket| socket.as_os_str().as_bytes() == name)
            .and_then(|socket| UnixStream::connect(socket).ok())
            // The program's filter refuses the call that would change this.
            .filter(|stream| stream.set_nonblocking(true).is_ok());
        if answer(&channel, opened.as_ref()).is_err() {
            return;
        }
    }
}

fn answer(channel: &OwnedFd, opened: Option<&UnixStream>) -> io::Result<()> {
    let opened: Vec<_> = opened.into_iter().map(AsFd::as_fd).collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut attached = SendAncillaryBuffer::new(&mut space);
    if !opened.is_empty() && !attached.push(SendAncillaryMessage::ScmRights(&opened)) {
        return Err(io::ErrorKind::OutOfMemory.into());
    }
    let byte = [u8::from(!opened.is_empty())];
    sendmsg(
        channel,
        &[IoSlice::new(&byte)],
        &mut attached,
        SendFlags::NOSIGNAL,
    )?;
    Ok(())
}

/// The program's side: a connection to `socket`, already nonblocking. One
/// question at a time: the caller holds the channel until this returns.
pub fn ask(channel: BorrowedFd<'_>, socket: &Path) -> io::Result<UnixStream> {
    rustix::io::write(channel, socket.as_os_str().as_bytes())?;
    let mut byte = [0];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut attached = RecvAncillaryBuffer::new(&mut space);
    loop {
        match recvmsg(
            channel,
            &mut [IoSliceMut::new(&mut byte)],
            &mut attached,
            RecvFlags::CMSG_CLOEXEC,
        ) {
            Err(rustix::io::Errno::INTR) => continue,
            answered => answered?,
        };
        break;
    }
    for message in attached.drain() {
        if let RecvAncillaryMessage::ScmRights(mut handed) = message {
            if let Some(handed) = handed.next() {
                return Ok(handed.into());
            }
        }
    }
    Err(io::ErrorKind::ConnectionRefused.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixListener;

    #[test]
    fn only_a_listed_socket_is_handed_over() {
        let folder = tempfile::tempdir().unwrap();
        let (listed, other) = (folder.path().join("0.sock"), folder.path().join("other"));
        let listener = UnixListener::bind(&listed).unwrap();
        let _other = UnixListener::bind(&other).unwrap();
        let (ours, theirs) = channel().unwrap();
        let sockets = vec![listed.clone(), folder.path().join("closed.sock")];
        let runtime = std::thread::spawn(move || hand_out(ours, &sockets));

        for refused in [
            other.as_path(),
            Path::new("/"),
            &folder.path().join("0.sock/../other"),
            &folder.path().join("closed.sock"),
            &folder.path().join("x".repeat(200)),
        ] {
            let error = ask(theirs.as_fd(), refused).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
        }
        // A refusal does not spoil the next question.
        for word in [b"one", b"two"] {
            let mut stream = ask(theirs.as_fd(), &listed).unwrap();
            let (mut served, _) = listener.accept().unwrap();
            served.write_all(word).unwrap();
            stream.set_nonblocking(false).unwrap();
            let mut heard = [0; 3];
            stream.read_exact(&mut heard).unwrap();
            assert_eq!(&heard, word);
        }
        // Runtime's side ends with the program.
        drop(theirs);
        runtime.join().unwrap();
    }

    #[test]
    fn a_handed_connection_does_not_block() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("0.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        let theirs = serve(vec![socket.clone()]).unwrap();
        let mut stream = ask(theirs.as_fd(), &socket).unwrap();
        let error = stream.read(&mut [0]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn a_program_that_starts_later_finds_neither_channel_nor_connection() {
        use std::os::unix::fs::MetadataExt as _;
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("0.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        let theirs = serve(vec![socket.clone()]).unwrap();
        let stream = ask(theirs.as_fd(), &socket).unwrap();
        let mut list = std::process::Command::new("/bin/ls");
        let list = list.args(["-l", "/proc/self/fd"]).output().unwrap().stdout;
        let list = String::from_utf8(list).unwrap();
        assert!(list.contains("pipe:["), "the list names its own output");
        for held in [theirs, stream.into()] {
            let inode = std::fs::File::from(held).metadata().unwrap().ino();
            assert!(!list.contains(&format!("socket:[{inode}]")));
        }
    }
}
