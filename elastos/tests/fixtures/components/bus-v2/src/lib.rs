wit_bindgen::generate!({
    path: ["../../../../wit/packages-earlier/core-0.1", "../../../../wit/packages-earlier/ui-0.2"],
    inline: "package elastos:conformance; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:conformance/app",
    generate_all,
});

use elastos::core::types::{BusError, Event};

/// The core package this fixture binds. The runtime must report it through the
/// runtime interface before the guest touches any other host authority.
const EXPECTED_ABI: &str = "elastos:core@0.1.0";

/// The one resource this fixture's manifest asks for. The guest exercises the
/// capability path against it so the admission test can watch the bridge see
/// the manifest ceiling.
const ASKED_RESOURCE: &str = "elastos://conformance/bus-v2-fixture";

struct BusV2Conformance;

impl exports::elastos::core::lifecycle::Guest for BusV2Conformance {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        sweep_host_interfaces().await?;
        while let Some(_event) = events.next().await {}
        Ok(())
    }
}

/// Exercises each interface that its manifest names once. The test environments this fixture
/// runs in refuse each authority call, and the sweep treats every refusal as
/// expected; only two identity facts are asserted: the runtime must report the
/// core package, and the identity context must carry a capsule. Anything else
/// fails the resident, which turns the admission tests red.
async fn sweep_host_interfaces() -> Result<(), BusError> {
    let runtime = elastos::core::runtime::info();
    if runtime.abi != EXPECTED_ABI {
        return Err(BusError::Invalid(format!(
            "fixture requires {EXPECTED_ABI}, received {}",
            runtime.abi
        )));
    }

    let identity = elastos::core::identity::context();
    if identity.capsule.is_empty() {
        return Err(BusError::Invalid(
            "identity context carries no capsule".to_string(),
        ));
    }

    let _now = elastos::core::clock::now_ms();
    let _random = elastos::core::random::fill(8);

    // The async authority calls: each one is refused in the test environments,
    // and each refusal is dropped on the floor. The capability request names
    // the manifest's own ask, so an unsealed bridge records it under the
    // ceiling this fixture's manifest declares.
    let _capability = elastos::core::capabilities::request(
        ASKED_RESOURCE.to_string(),
        vec!["read".to_string()],
        "bus-v2 conformance sweep".to_string(),
    )
    .await;

    let _invoke = elastos::core::providers::invoke(
        elastos::core::types::InvokeRequest {
            resource: ASKED_RESOURCE.to_string(),
            operation: "read".to_string(),
            grant: None,
            params: Vec::new(),
        },
        None,
    )
    .await;

    let _present = elastos::ui::ui::present(vec![elastos::ui::ui::Block::Paragraph(vec![
        elastos::ui::ui::Span::Plain("bus-v2".to_string()),
    ])])
    .await;

    Ok(())
}

export!(BusV2Conformance);
