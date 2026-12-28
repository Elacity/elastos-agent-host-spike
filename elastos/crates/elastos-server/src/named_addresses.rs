//! What an address on the owner's list may lead to.
//!
//! The list has names. A name is looked up at each connection, and what it
//! means can change, so the answer is checked there: a name leads to a public
//! address. `localhost` leads to this computer, and an address that is written
//! as a number is the one the owner allowed; neither is looked up elsewhere.
//! The chain helper builds this same file.

use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

pub type Lookup = fn(&str) -> io::Result<Vec<SocketAddr>>;

pub fn system_lookup(name: &str) -> io::Result<Vec<SocketAddr>> {
    Ok((name, 0).to_socket_addrs()?.collect())
}

/// Why no address of a name was admitted when a VPN app on this computer made
/// up every one of them. Such an app answers from 198.18.0.0/15, which is not
/// public, and keeps the real address to itself.
#[derive(Debug)]
pub struct MadeUpAddress;

impl MadeUpAddress {
    /// The ending says that the same request can work later.
    pub const CODE: &'static str = "real_address_unavailable";
    pub const TEXT: &'static str =
        "A VPN app on this computer hides the real address. Turn off its fake-IP mode.";

    fn is(at: &SocketAddr) -> bool {
        matches!(at.ip(), IpAddr::V4(ip) if matches!(ip.octets(), [198, 18 | 19, ..]))
    }

    /// Whether this is behind a failed request.
    pub fn caused(error: &(dyn std::error::Error + 'static)) -> bool {
        std::iter::successors(Some(error), |at| at.source()).any(|at| {
            at.downcast_ref::<io::Error>()
                .and_then(io::Error::get_ref)
                .is_some_and(|inner| inner.is::<Self>())
        })
    }
}

impl std::fmt::Display for MadeUpAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(Self::TEXT)
    }
}

impl std::error::Error for MadeUpAddress {}

pub struct CheckedNames {
    pub is_public: fn(IpAddr) -> bool,
    pub lookup: Lookup,
}

impl CheckedNames {
    fn admit(&self, name: &str, found: Vec<SocketAddr>) -> io::Result<Vec<SocketAddr>> {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        let here = name == "localhost" || name.ends_with(".localhost");
        let may = |ip: IpAddr| match here {
            true => ip.is_loopback(),
            false => (self.is_public)(ip),
        };
        let made_up = !here && !found.is_empty() && found.iter().all(MadeUpAddress::is);
        let admitted: Vec<_> = found.into_iter().filter(|at| may(at.ip())).collect();
        match admitted.is_empty() {
            true if made_up => Err(io::Error::other(MadeUpAddress)),
            true => Err(io::Error::other(
                "the allowed name does not lead to a public address",
            )),
            false => Ok(admitted),
        }
    }
}

type Found = io::Result<Vec<SocketAddr>>;

/// How many lookups may wait at once. One that gets no answer waits long after
/// its asker has gone.
const LOOKUPS: usize = 32;
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// A place among them, given back when the lookup has ended.
struct Place(&'static AtomicUsize);

impl Place {
    fn take(waiting: &'static AtomicUsize) -> io::Result<Self> {
        let next = |taken| (taken < LOOKUPS).then_some(taken + 1);
        waiting
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, next)
            .map(|_| Self(waiting))
            .map_err(|_| io::Error::other("too many names are being looked up; try again later"))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The lookup waits in a thread of its own. The waiter may be gone by then.
fn in_a_thread(
    lookup: Lookup,
    name: String,
    waiting: &'static AtomicUsize,
) -> impl Future<Output = Found> + Send {
    let place: Arc<Mutex<(Option<Found>, Option<Waker>)>> = Arc::default();
    let result = place.clone();
    let started = Place::take(waiting).and_then(|waits| {
        std::thread::Builder::new().spawn(move || {
            let found = lookup(&name);
            drop(waits);
            let mut place = result.lock().unwrap_or_else(|error| error.into_inner());
            place.0 = Some(found);
            if let Some(waker) = place.1.take() {
                waker.wake();
            }
        })
    });
    let mut failed = started.err();
    std::future::poll_fn(move |context| {
        if let Some(error) = failed.take() {
            return Poll::Ready(Err(error));
        }
        let mut place = place.lock().unwrap_or_else(|error| error.into_inner());
        match place.0.take() {
            Some(found) => Poll::Ready(found),
            None => {
                place.1 = Some(context.waker().clone());
                Poll::Pending
            }
        }
    })
}

impl Resolve for CheckedNames {
    fn resolve(&self, name: Name) -> Resolving {
        let names = Self { ..*self };
        let found = in_a_thread(self.lookup, name.as_str().to_owned(), &WAITING);
        let checked = async move {
            let admitted = names.admit(name.as_str(), found.await?)?;
            Ok(Box::new(admitted.into_iter()) as Addrs)
        };
        Box::pin(checked) as Pin<Box<_>>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Waits without a runtime: the chain helper builds this file without one.
    fn wait<T>(ends: impl Future<Output = T>) -> T {
        struct Here(std::thread::Thread);
        impl std::task::Wake for Here {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Arc::new(Here(std::thread::current())).into();
        let mut context = std::task::Context::from_waker(&waker);
        let mut ends = std::pin::pin!(ends);
        loop {
            match ends.as_mut().poll(&mut context) {
                Poll::Ready(ended) => return ended,
                Poll::Pending => std::thread::park(),
            }
        }
    }

    #[test]
    fn lookups_without_an_answer_leave_a_bounded_number_of_threads() {
        static HERE: AtomicUsize = AtomicUsize::new(0);
        static ANSWERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let no_answer: Lookup = |_| {
            while !ANSWERS.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Ok(Vec::new())
        };
        let ask = || in_a_thread(no_answer, "name".into(), &HERE);
        let waiting: Vec<_> = (0..LOOKUPS).map(|_| ask()).collect();
        let one_more = ask();
        ANSWERS.store(true, Ordering::SeqCst);
        assert!(wait(one_more).is_err(), "one more thread waited");
        for lookup in waiting {
            wait(lookup).unwrap();
        }
        wait(ask()).unwrap();
    }
}
