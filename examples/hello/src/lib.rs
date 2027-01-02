//! Minimal portable ElastOS Component capsule.
//! The app checks the Runtime ABI before it shows a greeting.

#[cfg(target_arch = "wasm32")]
wit_bindgen::generate!({
    path: ["../../elastos/wit/packages/core-0.1", "../../elastos/wit/packages/ui-0.2"],
    inline: "package elastos:hello; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:hello/app",
    generate_all,
});

#[cfg(any(test, target_arch = "wasm32"))]
const EXPECTED_RUNTIME_ABI: &str = "elastos.component/v1";

#[cfg(target_arch = "wasm32")]
struct Hello;

#[cfg(target_arch = "wasm32")]
impl exports::elastos::core::lifecycle::Guest for Hello {
    async fn run(
        mut events: wit_bindgen::StreamReader<exports::elastos::core::lifecycle::Event>,
    ) -> Result<(), elastos::core::types::BusError> {
        use elastos::ui::ui::{present, Block, Span};
        use exports::elastos::core::lifecycle::Event;

        let runtime = elastos::core::runtime::info();
        validate_runtime_abi(&runtime.abi).map_err(elastos::core::types::BusError::Invalid)?;

        // Reading identity demonstrates a Runtime-owned fact. This does not
        // request a capability or access a provider.
        let _identity = elastos::core::identity::context();
        present(vec![Block::Paragraph(vec![Span::Plain("Hello!".into())])]).await?;
        while let Some(event) = events.next().await {
            if matches!(event, Event::StopRequested | Event::Closed) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn validate_runtime_abi(runtime_abi: &str) -> Result<(), String> {
    if runtime_abi == EXPECTED_RUNTIME_ABI {
        return Ok(());
    }

    Err(format!(
        "hello requires {EXPECTED_RUNTIME_ABI}, received {runtime_abi}"
    ))
}

#[cfg(target_arch = "wasm32")]
export!(Hello);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_accepts_the_elastos_component_v1_runtime() {
        assert_eq!(validate_runtime_abi("elastos.component/v1"), Ok(()));
    }

    #[test]
    fn component_rejects_a_different_runtime_abi() {
        assert_eq!(
            validate_runtime_abi("wasi-preview1"),
            Err("hello requires elastos.component/v1, received wasi-preview1".to_string())
        );
    }
}
