wit_bindgen::generate!({
    path: "wit",
    world: "product-capsule-v2",
});

use elastos::bus::types::{BusError, Event};

/// The contract this fixture binds. The runtime must report it through the
/// runtime interface before the guest touches any other host authority.
const EXPECTED_ABI: &str = "elastos:bus@2.0.0";

/// The one resource this fixture's manifest asks for. The guest exercises the
/// capability path against it so the admission test can watch the bridge see
/// the manifest ceiling.
const ASKED_RESOURCE: &str = "elastos://conformance/bus-v2-fixture";

struct BusV2Conformance;

impl exports::elastos::bus::lifecycle::Guest for BusV2Conformance {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        sweep_host_interfaces().await?;
        while let Some(_event) = events.next().await {}
        Ok(())
    }
}

/// Exercises every Bus v2 host import once. The test environments this fixture
/// runs in refuse each authority call, and the sweep treats every refusal as
/// expected; only two identity facts are asserted: the runtime must report the
/// v2 contract, and the identity context must carry a capsule. Anything else
/// fails the resident, which turns the admission tests red.
async fn sweep_host_interfaces() -> Result<(), BusError> {
    let runtime = elastos::bus::runtime::info();
    if runtime.abi != EXPECTED_ABI {
        return Err(BusError::Invalid(format!(
            "fixture requires {EXPECTED_ABI}, received {}",
            runtime.abi
        )));
    }

    let identity = elastos::bus::identity::context();
    if identity.capsule.is_empty() {
        return Err(BusError::Invalid(
            "identity context carries no capsule".to_string(),
        ));
    }

    let _now = elastos::bus::clock::now_ms();
    let _random = elastos::bus::random::fill(8);

    // The async authority calls: each one is refused in the test environments,
    // and each refusal is dropped on the floor. The capability request names
    // the manifest's own ask, so an unsealed bridge records it under the
    // ceiling this fixture's manifest declares.
    let _capability = elastos::bus::capabilities::request(
        ASKED_RESOURCE.to_string(),
        vec!["read".to_string()],
        "bus-v2 conformance sweep".to_string(),
    )
    .await;

    let _invoke = elastos::bus::providers::invoke(
        elastos::bus::types::InvokeRequest {
            resource: ASKED_RESOURCE.to_string(),
            operation: "read".to_string(),
            grant: None,
            params: Vec::new(),
        },
        None,
    )
    .await;

    let _present = elastos::bus::ui::present(vec![
        elastos::bus::ui::Block::Paragraph(vec![elastos::bus::ui::Span::Plain(
            "bus-v2".to_string(),
        )]),
        elastos::bus::ui::Block::Entry(elastos::bus::ui::Entry {
            action: "edit".to_string(),
            label: "Text".to_string(),
            value: String::new(),
        }),
    ])
    .await;

    Ok(())
}

export!(BusV2Conformance);
