use capsule_kit_guest::v2::{BusError, Transport};
use std::future::Future;
use std::task::{Context, Poll, Waker};

#[derive(Debug, PartialEq)]
enum WireError {
    Denied(String),
    NotFound(String),
    Invalid(String),
    Unavailable(String),
    Timeout(String),
    Conflict(String),
    Internal(String),
}
capsule_kit_guest::v2_error_conversions!(WireError);

struct Fake(Result<Vec<u8>, WireError>);
impl Transport for Fake {
    type Request = Vec<u8>;
    type Response = Vec<u8>;
    async fn call(&mut self, request: Vec<u8>) -> Result<Vec<u8>, BusError> {
        assert_eq!(request, b"request");
        std::mem::replace(&mut self.0, Ok(Vec::new())).map_err(Into::into)
    }
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fake transport should complete"),
    }
}

// Acceptance: All existing BusError variants preserve identity and reason
#[test]
fn all_existing_bus_error_variants_preserve_identity_and_reason() {
    let variants = [
        (
            WireError::Denied as fn(String) -> WireError,
            BusError::Denied as fn(String) -> BusError,
        ),
        (
            WireError::NotFound as fn(String) -> WireError,
            BusError::NotFound as fn(String) -> BusError,
        ),
        (
            WireError::Invalid as fn(String) -> WireError,
            BusError::Invalid as fn(String) -> BusError,
        ),
        (
            WireError::Unavailable as fn(String) -> WireError,
            BusError::Unavailable as fn(String) -> BusError,
        ),
        (
            WireError::Timeout as fn(String) -> WireError,
            BusError::Timeout as fn(String) -> BusError,
        ),
        (
            WireError::Conflict as fn(String) -> WireError,
            BusError::Conflict as fn(String) -> BusError,
        ),
        (
            WireError::Internal as fn(String) -> WireError,
            BusError::Internal as fn(String) -> BusError,
        ),
    ];
    for (wire, shared) in variants {
        for reason in [
            "",
            "the selected object changed",
            "read refused: café\nretry",
        ] {
            let mut fake = Fake(Err(wire(reason.into())));
            let error = ready(fake.call(b"request".to_vec())).unwrap_err();
            assert_eq!(error, shared(reason.into()));
            assert_eq!(WireError::from(error), wire(reason.into()));
        }
    }
}

#[test]
fn transport_preserves_success_bytes() {
    let mut fake = Fake(Ok(vec![0, 255, 42]));
    assert_eq!(ready(fake.call(b"request".to_vec())).unwrap(), [0, 255, 42]);
}
