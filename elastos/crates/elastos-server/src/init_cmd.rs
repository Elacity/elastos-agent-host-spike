pub fn run_init(name: String, capsule_type: String) -> anyhow::Result<()> {
    match capsule_type.as_str() {
        "wasm" => elastos_server::init::init_capsule(&name)?,
        "bus2" => elastos_server::init::init_bus2_capsule(&name)?,
        "content" => elastos_server::init::init_content_capsule(&name)?,
        _ => anyhow::bail!(
            "Unknown capsule type '{}'. Supported: wasm, bus2, content",
            capsule_type
        ),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_bus2_dispatches_to_name_validation_before_writing() {
        for kind in ["bus2", "wasm"] {
            let error = run_init("../escape".into(), kind.into()).unwrap_err();
            assert!(
                error.to_string().starts_with("Capsule name must be"),
                "{kind}: {error}"
            );
        }
    }
}
