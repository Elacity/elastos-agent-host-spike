use capsule_kit_guest::v2::{
    read_range, BusError, ByteStream, OpenedRead, RangeInvoke, RangeRead, RangeRequest, StreamEnd,
    Transport,
};
use std::cell::Cell;
use std::future::{ready, Future, Ready};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

struct Stream {
    bytes: Vec<u8>,
    end: StreamEnd,
    reads: Rc<Cell<usize>>,
}
impl ByteStream for Stream {
    async fn read(&mut self, limit: usize) -> (StreamEnd, Vec<u8>) {
        self.reads.set(self.reads.get() + 1);
        let len = limit.min(self.bytes.len());
        let part = self.bytes.drain(..len).collect();
        let end = if self.bytes.is_empty() {
            self.end
        } else {
            StreamEnd::More
        };
        (end, part)
    }
}
struct Host {
    calls: usize,
    reads: Rc<Cell<usize>>,
    status: String,
    error: Option<BusError>,
    extra: bool,
    end: StreamEnd,
    trailer: Result<(), BusError>,
}
impl Default for Host {
    fn default() -> Self {
        Self {
            calls: 0,
            reads: Rc::new(Cell::new(0)),
            status: "ok;revision=r1".into(),
            error: None,
            extra: false,
            end: StreamEnd::Closed,
            trailer: Ok(()),
        }
    }
}
impl Transport for Host {
    type Request = RangeInvoke;
    type Response = OpenedRead<Stream, Ready<Result<(), BusError>>>;
    async fn call(&mut self, request: RangeInvoke) -> Result<Self::Response, BusError> {
        self.calls += 1;
        assert_eq!(request.resource, "localhost://object");
        assert_eq!(request.grant, "grant:1");
        assert_eq!(request.operation, "read");
        let params: serde_json::Value = serde_json::from_slice(&request.params).unwrap();
        assert!(params.get("if_revision").is_none_or(|v| v.is_string()));
        if let Some(error) = self.error.clone() {
            return Err(error);
        }
        let start = params["offset"].as_u64().unwrap().min(10) as usize;
        let length = params["length"].as_u64().unwrap() as usize;
        let end = (start + length + usize::from(self.extra)).min(10);
        Ok(OpenedRead {
            status: self.status.clone(),
            stream: Stream {
                bytes: b"0123456789"[start..end].to_vec(),
                end: self.end,
                reads: self.reads.clone(),
            },
            trailer: ready(self.trailer.clone()),
        })
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fake must complete"),
    }
}
fn request() -> RangeRequest<'static> {
    RangeRequest {
        resource: "localhost://object",
        grant: "grant:1",
        offset: 3,
        length: 4,
        if_revision: None,
    }
}
fn read(host: &mut Host, request: RangeRequest<'_>, cap: usize) -> Result<RangeRead, BusError> {
    run(read_range(host, request, cap, 2))
}
#[test]
fn nonzero_offset_returns_exact_window_and_revision() {
    let mut host = Host::default();
    let result = read(&mut host, request(), 8).unwrap();
    assert_eq!(result.bytes, b"3456");
    assert_eq!(result.revision, "r1");
    assert_eq!(host.calls, 1);
}
#[test]
fn eof_clips_the_window_including_past_eof() {
    for (offset, expected) in [(8, b"89".as_slice()), (10, b""), (u64::MAX - 4, b"")] {
        let result = read(
            &mut Host::default(),
            RangeRequest {
                offset,
                ..request()
            },
            8,
        )
        .unwrap();
        assert_eq!(result.bytes, expected);
        assert_eq!(result.revision, "r1");
    }
}
#[test]
fn matching_revision_passes_and_stale_revision_exposes_zero_bytes() {
    let mut host = Host::default();
    assert_eq!(
        read(
            &mut host,
            RangeRequest {
                if_revision: Some("r1"),
                ..request()
            },
            8
        )
        .unwrap()
        .bytes,
        b"3456"
    );
    for error in [Some(BusError::Conflict("stale_revision".into())), None] {
        let mut host = Host {
            error,
            ..Host::default()
        };
        let result = read(
            &mut host,
            RangeRequest {
                if_revision: Some("old"),
                ..request()
            },
            8,
        );
        assert!(
            matches!(result, Err(BusError::Conflict(reason)) if reason.starts_with("stale_revision"))
        );
        assert_eq!(host.reads.get(), 0, "revision is checked before reading");
    }
}
#[test]
fn invalid_requests_are_refused_before_transport_call() {
    let quotes = "\"".repeat(128);
    let long = "r".repeat(129);
    let mut cases = vec![
        RangeRequest {
            resource: "",
            ..request()
        },
        RangeRequest {
            grant: "",
            ..request()
        },
        RangeRequest {
            length: 0,
            ..request()
        },
        RangeRequest {
            length: 9,
            ..request()
        },
        RangeRequest {
            length: 16 * 1024 * 1024 + 1,
            ..request()
        },
        RangeRequest {
            offset: u64::MAX - 2,
            ..request()
        },
    ];
    for revision in ["", "\n", "\x7f", "café", &quotes, &long] {
        cases.push(RangeRequest {
            if_revision: Some(revision),
            ..request()
        });
    }
    for request in cases {
        let denied = request.grant.is_empty();
        let cap = if request.length > 16 * 1024 * 1024 {
            usize::MAX
        } else {
            8
        };
        let mut host = Host::default();
        let result = read(&mut host, request, cap);
        assert!(if denied {
            matches!(result, Err(BusError::Denied(_)))
        } else {
            matches!(result, Err(BusError::Invalid(_)))
        });
        assert_eq!(host.calls, 0);
    }
    let mut host = Host::default();
    assert!(read(&mut host, request(), 0).is_err());
    assert_eq!(host.calls, 0);
}
#[test]
fn revision_and_parameter_boundaries_pass() {
    let revision = "r".repeat(128);
    let mut host = Host {
        status: format!("ok;revision={revision}"),
        ..Host::default()
    };
    assert_eq!(
        read(
            &mut host,
            RangeRequest {
                if_revision: Some(&revision),
                ..request()
            },
            8
        )
        .unwrap()
        .revision,
        revision
    );
    assert_eq!(
        read(
            &mut Host::default(),
            RangeRequest {
                length: 16 * 1024 * 1024,
                offset: 0,
                ..request()
            },
            usize::MAX
        )
        .unwrap()
        .bytes,
        b"0123456789"
    );
}
#[test]
fn bad_status_is_refused_before_reading() {
    for status in [
        "ok",
        "revision=r1",
        "ok;revision=",
        "ok;revision=é",
        "ok;revision=\n",
        "ok;revision=\x7f",
        &format!("ok;revision={}", "r".repeat(129)),
    ] {
        let mut host = Host {
            status: status.into(),
            ..Host::default()
        };
        assert!(matches!(
            read(&mut host, request(), 8),
            Err(BusError::Invalid(_))
        ));
        assert_eq!(host.reads.get(), 0);
    }
}
#[test]
fn overflow_cancellation_and_failed_trailer_expose_zero_bytes() {
    let mut host = Host {
        extra: true,
        ..Host::default()
    };
    assert!(matches!(
        read(&mut host, request(), 8),
        Err(BusError::Invalid(_))
    ));
    let mut host = Host {
        end: StreamEnd::Cancelled,
        ..Host::default()
    };
    assert!(matches!(
        read(&mut host, request(), 8),
        Err(BusError::Unavailable(_))
    ));
    let error = BusError::Internal("trailer failed".into());
    let mut host = Host {
        trailer: Err(error.clone()),
        ..Host::default()
    };
    assert_eq!(read(&mut host, request(), 8).unwrap_err(), error);
}
