use capsule_kit_guest::v2::{
    read_bounded, read_bounded_with_failure, BusError, ByteStream, ReadFailure, StreamEnd,
};
use std::future::Future;
use std::task::{Context, Poll, Waker};

/// A scripted stream: it hands out `data` in reads of at most the asked
/// limit, then ends with `end`. It records every limit it was asked for.
struct Fake {
    data: Vec<u8>,
    at: usize,
    end: StreamEnd,
    limits: Vec<usize>,
}

impl Fake {
    fn new(len: usize, end: StreamEnd) -> Self {
        let data = (0..len).map(|at| (at % 251) as u8).collect();
        Self {
            data,
            at: 0,
            end,
            limits: Vec::new(),
        }
    }
}

impl ByteStream for &mut Fake {
    async fn read(&mut self, limit: usize) -> (StreamEnd, Vec<u8>) {
        self.limits.push(limit);
        if self.at == self.data.len() {
            return (self.end, Vec::new());
        }
        let to = self.data.len().min(self.at + limit);
        let part = self.data[self.at..to].to_vec();
        self.at = to;
        (StreamEnd::More, part)
    }
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fake stream should complete"),
    }
}

const CAP: usize = 10;
const CHUNK: usize = 4;

fn read(stream: &mut Fake, trailer: Result<(), BusError>) -> Result<Vec<u8>, BusError> {
    ready(read_bounded(stream, async { trailer }, CAP, CHUNK))
}

// Acceptance: an exact-cap read passes; overflow, cancellation and a failed
// trailer expose zero usable bytes
#[test]
fn exact_cap_passes_and_overflow_cancellation_and_failed_trailer_expose_zero_bytes() {
    let mut exact = Fake::new(CAP, StreamEnd::Closed);
    assert_eq!(read(&mut exact, Ok(())), Ok(exact.data.clone()));

    let mut over = Fake::new(CAP + 1, StreamEnd::Closed);
    assert_eq!(
        read(&mut over, Ok(())),
        Err(BusError::Invalid(format!(
            "more than the {CAP} bytes asked for arrived; none are used"
        )))
    );

    let mut cancelled = Fake::new(CAP - 3, StreamEnd::Cancelled);
    assert_eq!(
        read(&mut cancelled, Ok(())),
        Err(BusError::Unavailable("the read was cancelled".into()))
    );

    let failed = BusError::Invalid("object grew past the cap while it was read".into());
    let mut trailer = Fake::new(CAP, StreamEnd::Closed);
    assert_eq!(read(&mut trailer, Err(failed.clone())), Err(failed));
}

#[test]
fn reads_never_ask_for_more_than_one_byte_past_the_cap() {
    let mut exact = Fake::new(CAP, StreamEnd::Closed);
    read(&mut exact, Ok(())).unwrap();
    assert_eq!(exact.limits, [4, 4, 3, 1]);

    let mut over = Fake::new(3 * CAP, StreamEnd::Closed);
    read(&mut over, Ok(())).unwrap_err();
    assert_eq!(over.limits, [4, 4, 3]);
    assert_eq!(over.at, CAP + 1, "nothing is read after the overflow");
}

#[test]
fn an_empty_object_and_a_zero_cap_are_read_whole() {
    let mut empty = Fake::new(0, StreamEnd::Closed);
    assert_eq!(
        ready(read_bounded(&mut empty, async { Ok(()) }, 0, CHUNK)),
        Ok(Vec::new())
    );
    assert_eq!(empty.limits, [1]);
}

#[test]
fn a_source_that_ignores_the_limit_is_still_refused_at_the_cap() {
    struct Flood;
    impl ByteStream for Flood {
        async fn read(&mut self, _limit: usize) -> (StreamEnd, Vec<u8>) {
            (StreamEnd::More, vec![7; 2 * CAP])
        }
    }
    assert!(matches!(
        ready(read_bounded(Flood, async { Ok(()) }, CAP, CHUNK)),
        Err(BusError::Invalid(_))
    ));
}

#[test]
fn byte_adapter_keeps_limits_bytes_and_all_stream_endings() {
    enum Result {
        Complete(usize),
        Dropped,
        Cancelled,
    }
    struct Reader(Result);
    impl Reader {
        async fn read(&mut self, buffer: Vec<u8>) -> (Result, Vec<u8>) {
            assert_eq!(buffer.capacity(), 7);
            (std::mem::replace(&mut self.0, Result::Dropped), vec![42])
        }
    }
    capsule_kit_guest::v2_byte_stream!(Stream, Reader, Result);
    for (wire, expected) in [
        (Result::Complete(1), StreamEnd::More),
        (Result::Dropped, StreamEnd::Closed),
        (Result::Cancelled, StreamEnd::Cancelled),
    ] {
        if let Result::Complete(count) = wire {
            assert_eq!(count, 1);
        }
        assert_eq!(ready(Stream(Reader(wire)).read(7)), (expected, vec![42]));
    }
}

#[test]
fn typed_read_failure_keeps_local_failures_distinct_from_trailer_errors() {
    let mut over = Fake::new(CAP + 1, StreamEnd::Closed);
    assert_eq!(
        ready(read_bounded_with_failure(
            &mut over,
            async { panic!("overflow must not await the trailer") },
            CAP,
            CHUNK
        )),
        Err(ReadFailure::OverLimit)
    );

    let mut cancelled = Fake::new(CAP, StreamEnd::Cancelled);
    assert_eq!(
        ready(read_bounded_with_failure(
            &mut cancelled,
            async { panic!("cancellation must not await the trailer") },
            CAP,
            CHUNK
        )),
        Err(ReadFailure::Cancelled)
    );

    let mut exact = Fake::new(CAP, StreamEnd::Closed);
    let trailer_error = BusError::Unavailable("the read was cancelled".into());
    assert_eq!(
        ready(read_bounded_with_failure(
            &mut exact,
            async { Err(trailer_error.clone()) },
            CAP,
            CHUNK
        )),
        Err(ReadFailure::Trailer(trailer_error))
    );
}
