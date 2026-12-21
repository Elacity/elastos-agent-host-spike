//! The helper owns both sockets. The caller has checked the destination.
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

pub(super) fn dial(addr: &SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(addr, timeout)
}

pub(super) fn forward_pair(
    runtime: UnixStream,
    remote: TcpStream,
    buffer_bytes: usize,
) -> Result<(), String> {
    let mut runtime_to_remote_in = runtime.try_clone().map_err(|err| err.to_string())?;
    let mut remote_to_runtime_out = runtime;
    let mut remote_to_runtime_in = remote.try_clone().map_err(|err| err.to_string())?;
    let mut runtime_to_remote_out = remote;
    runtime_to_remote_in
        .set_read_timeout(Some(Duration::from_millis(250)))
        .map_err(|err| err.to_string())?;
    remote_to_runtime_in
        .set_read_timeout(Some(Duration::from_millis(250)))
        .map_err(|err| err.to_string())?;
    let done = Arc::new(AtomicBool::new(false));
    let done_to_remote = Arc::clone(&done);

    let forward_to_remote = thread::spawn(move || {
        let result = copy_stream_until_done(
            &mut runtime_to_remote_in,
            &mut runtime_to_remote_out,
            buffer_bytes,
            &done_to_remote,
        );
        done_to_remote.store(true, Ordering::Relaxed);
        let _ = runtime_to_remote_out.shutdown(Shutdown::Write);
        result
    });
    let forward_to_runtime = copy_stream_until_done(
        &mut remote_to_runtime_in,
        &mut remote_to_runtime_out,
        buffer_bytes,
        &done,
    );
    done.store(true, Ordering::Relaxed);
    let _ = remote_to_runtime_out.shutdown(Shutdown::Both);
    let forward_to_remote = forward_to_remote
        .join()
        .map_err(|_| "browser local exit worker panicked".to_string())?;
    forward_to_runtime.and(forward_to_remote)
}

fn copy_stream_until_done<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    buffer_bytes: usize,
    done: &AtomicBool,
) -> Result<(), String> {
    let mut buffer = vec![0_u8; buffer_bytes];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => {
                writer
                    .write_all(&buffer[..read])
                    .map_err(|err| err.to_string())?;
                writer.flush().map_err(|err| err.to_string())?;
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if done.load(Ordering::Relaxed) {
                    return Ok(());
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}
