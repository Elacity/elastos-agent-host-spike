use capsule_kit_guest::carrier::{
    CarrierClient, CarrierReply, CarrierRequest, MAX_PAYLOAD_BYTES, MAX_TARGET_DID_BYTES,
};
use capsule_kit_guest::v2::{BusError, Transport};
use std::future::Future;
use std::task::{Context, Poll, Waker};

fn ready<T>(future: impl Future<Output = T>) -> T {
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test transport should complete"),
    }
}

struct Approved {
    target: String,
    payload: Vec<u8>,
    reply: Result<CarrierReply, BusError>,
}
impl Transport for Approved {
    type Request = CarrierRequest;
    type Response = CarrierReply;
    async fn call(&mut self, request: CarrierRequest) -> Result<CarrierReply, BusError> {
        assert_eq!(request.target_did(), self.target);
        assert_eq!(request.payload(), self.payload);
        self.reply.clone()
    }
}

#[test]
fn current_runtime_returns_typed_unavailable() {
    let error = ready(CarrierClient::current_runtime().send("did:key:alice", b"hello"));
    assert_eq!(
        error,
        Err(BusError::Unavailable(
            "carrier dispatch is not available on the current Runtime bus contract".into()
        ))
    );
}

#[test]
fn approved_transport_preserves_target_did_and_payload_exactly() {
    let max_did = format!("did:example:{}", "x".repeat(MAX_TARGET_DID_BYTES - 12));
    for target in ["did:key:alice", "did:elastos:bob", max_did.as_str()] {
        for payload in [vec![], vec![0, b'\n', 255], vec![42; MAX_PAYLOAD_BYTES]] {
            let mut client = CarrierClient::with_transport(Approved {
                target: target.into(),
                payload: payload.clone(),
                reply: Ok(CarrierReply {
                    payload: payload.clone(),
                }),
            });
            assert_eq!(
                ready(client.send(target, &payload)),
                Ok(CarrierReply { payload })
            );
        }
    }
}

#[test]
fn all_bus_errors_preserve_variant_and_full_reason() {
    for variant in [
        BusError::Denied,
        BusError::NotFound,
        BusError::Invalid,
        BusError::Unavailable,
        BusError::Timeout,
        BusError::Conflict,
        BusError::Internal,
    ] {
        for reason in ["", "full reason: café\nretry"] {
            let error = variant(reason.into());
            let mut client = CarrierClient::with_transport(Approved {
                target: "did:key:alice".into(),
                payload: vec![],
                reply: Err(error.clone()),
            });
            assert_eq!(ready(client.send("did:key:alice", &[])), Err(error));
        }
    }
}

struct Uncalled;
impl Transport for Uncalled {
    type Request = CarrierRequest;
    type Response = CarrierReply;
    async fn call(&mut self, _: CarrierRequest) -> Result<CarrierReply, BusError> {
        panic!("invalid requests must be rejected before transport");
    }
}

#[test]
fn invalid_dids_and_oversized_requests_fail_before_transport() {
    let mut invalid = vec![
        "".into(),
        "key:alice".into(),
        "DID:key:alice".into(),
        "did::alice".into(),
        "did:Key:alice".into(),
        "did:k-y:alice".into(),
        "did:key:".into(),
        "https://example.org".into(),
        "did:key:café".into(),
        format!("did:key:{}", "x".repeat(MAX_TARGET_DID_BYTES)),
    ];
    for byte in 0..=127u8 {
        if !byte.is_ascii_graphic() || b"?#/\\".contains(&byte) {
            invalid.push(format!("did:key:a{}b", char::from(byte)));
        }
    }
    for did in invalid {
        assert!(
            matches!(
                ready(CarrierClient::with_transport(Uncalled).send(&did, &[])),
                Err(BusError::Invalid(_))
            ),
            "accepted {did:?}"
        );
    }
    assert!(matches!(
        ready(
            CarrierClient::with_transport(Uncalled)
                .send("did:key:alice", &vec![0; MAX_PAYLOAD_BYTES + 1])
        ),
        Err(BusError::Invalid(_))
    ));
}

#[test]
fn oversized_reply_is_invalid() {
    let mut client = CarrierClient::with_transport(Approved {
        target: "did:key:alice".into(),
        payload: vec![],
        reply: Ok(CarrierReply {
            payload: vec![0; MAX_PAYLOAD_BYTES + 1],
        }),
    });
    assert!(matches!(
        ready(client.send("did:key:alice", &[])),
        Err(BusError::Invalid(_))
    ));
}
