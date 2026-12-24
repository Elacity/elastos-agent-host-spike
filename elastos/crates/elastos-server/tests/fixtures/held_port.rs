//! A port of 127.0.0.1 that belongs to one test from its start to its end.
//!
//! `elastos serve` has to be told its port. The socket here has that port and
//! never listens. Linux then gives the port to nobody who asks for a free one,
//! refuses connections to it as before, and still lets the program that is told
//! the port listen there, also a second time after a restart. A Mac does not
//! answer a connection to such a socket, so there the port is only picked.
//! Where the program can say its port itself, give it port 0 instead.
pub struct HeldPort {
    port: u16,
    #[cfg(target_os = "linux")]
    _held: tokio::net::TcpSocket,
}

impl HeldPort {
    pub fn new() -> Self {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        // The servers of this program set the same option.
        socket.set_reuseaddr(true).unwrap();
        socket.bind(([127, 0, 0, 1], 0).into()).unwrap();
        Self {
            port: socket.local_addr().unwrap().port(),
            #[cfg(target_os = "linux")]
            _held: socket,
        }
    }

    pub fn addr(&self) -> std::net::SocketAddr {
        ([127, 0, 0, 1], self.port).into()
    }
}
