// Test-only Bus v2 guest. The fixture sends its independent expectations as a
// message because Bus time is monotonic and identity does not give a profile DID.
wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2" });
use elastos::bus::types::{BusError, Event, InvokeRequest};
use elastos::bus::ui::{Block, Span};
use elastos::bus::{capabilities, identity, providers, random, ui};
use elastos_common::{access_proof::verify, AccessProofChallenge};
use wit_bindgen::{StreamReader, StreamResult};

capsule_kit_guest::v2_error_conversions!(BusError);
capsule_kit_guest::v2_byte_stream!(Stream, StreamReader<u8>, StreamResult);

struct Paid;
const URI: &str = "localhost://launch/access-proof";

impl exports::elastos::bus::lifecycle::Guest for Paid {
    async fn run(mut events: StreamReader<Event>) -> Result<(), BusError> {
        let Some(Event::Message(input)) = events.next().await else {
            return Err(BusError::Invalid("Missing test challenge".into()));
        };
        let (home, holder, now): (String, String, u64) = serde_json::from_slice(&input).unwrap();
        let context = identity::context();
        assert_eq!(context.device.as_ref(), Some(&home));
        let grant =
            capabilities::request(URI.into(), vec!["read".into()], "Check purchase".into()).await?;
        let nonce = random::fill(32);
        let request = InvokeRequest {
            resource: URI.into(),
            operation: "prove".into(),
            grant: Some(grant.id),
            params: serde_json::to_vec(&serde_json::json!({"nonce": nonce})).unwrap(),
        };
        let (status, stream, trailer) = providers::invoke(request, None).await?;
        assert_eq!(status.status, "ok");
        let bytes = capsule_kit_guest::v2::read_bounded(
            Stream(stream),
            async { trailer.await.map_err(Into::into) },
            4096,
            4096,
        )
        .await?;
        let mut reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let data = &mut reply["data"];
        let signature: Vec<u8> = serde_json::from_value(data["signature"].take()).unwrap();
        let proof = serde_json::from_value(data["proof"].take()).unwrap();
        let challenge = AccessProofChallenge {
            trusted_signer_dids: &[&home],
            expected_item_id: &format!("base-mainnet:0x{}:7", "ab".repeat(20)),
            expected_holder_did: &holder,
            expected_session: &context.session,
            expected_nonce: &nonce,
            now_unix_secs: now,
        };
        verify(&proof, &signature, &challenge).map_err(|e| BusError::Denied(e.to_string()))?;
        assert_eq!(proof.block, 44);
        ui::present(vec![Block::Paragraph(vec![Span::Plain(
            "Paid item 7".into(),
        )])])
        .await?;
        // The first frame queues Opened. Keep the guest alive for Home's Stop.
        assert!(matches!(events.next().await, Some(Event::Opened)));
        assert!(matches!(events.next().await, Some(Event::Closed) | None));
        Ok(())
    }
}

export!(Paid);
