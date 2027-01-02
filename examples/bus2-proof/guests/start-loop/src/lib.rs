//! A guest whose start-up never ends. `wit-component` runs an exported
//! `_initialize` as the core start function, during instantiation, before
//! `lifecycle.run` can be called.

wit_bindgen::generate!({
    path: [
        "../../../../elastos/wit/packages-earlier/core-0.1",
        "../../../../elastos/wit/packages-earlier/ui-0.2",
        "../../../../elastos/wit/packages-earlier/modules-0.1",
        "../../wit",
    ],
    world: "elastos:bus2-proof/proof",
    generate_all,
});

use elastos::core::types::{BusError, Event};

#[no_mangle]
pub extern "C" fn _initialize() {
    let mut count: u64 = 0;
    loop {
        count = core::hint::black_box(count.wrapping_add(1));
    }
}

struct StartLoop;

impl exports::elastos::core::lifecycle::Guest for StartLoop {
    async fn run(_events: wit_bindgen::StreamReader<Event>) -> Result<(), BusError> {
        Ok(())
    }
}

export!(StartLoop);
