wit_bindgen::generate!({
    path: "../../../../wit-bus-v2",
    world: "product-capsule-v2",
});

use elastos::bus::types::Event;

struct BusV2Conformance;

impl exports::elastos::bus::lifecycle::Guest for BusV2Conformance {
    async fn run(mut events: wit_bindgen::StreamReader<Event>) -> Result<(), elastos::bus::types::BusError> {
        while let Some(_event) = events.next().await {}
        Ok(())
    }
}

export!(BusV2Conformance);
