use std::env;
use std::fs;

#[path = "../../../crates/elastos-server/src/build_cmd/encode.rs"]
mod encode;

fn main() -> anyhow::Result<()> {
    let (input, output, contract) = parse_args(env::args().skip(1))?;
    let core = fs::read(input)?;
    let component = encode::componentize_core(&core, contract.as_deref())?;
    fs::write(output, component)?;
    Ok(())
}

/// Parses the command line `<input> <output> [contract]`. Anything beyond the
/// optional contract argument is a mistake that must fail loudly instead of
/// being silently ignored, so the refusal names the unexpected argument.
fn parse_args<I: Iterator<Item = String>>(
    args: I,
) -> anyhow::Result<(String, String, Option<String>)> {
    let mut args = args;
    let input = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing input core wasm path"))?;
    let output = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing output component path"))?;
    let contract = args.next();
    if let Some(extra) = args.next() {
        anyhow::bail!("unexpected argument {extra:?}: usage is <input> <output> [contract]");
    }
    Ok((input, output, contract))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_accepts_the_documented_two_and_three_argument_forms() {
        let (input, output, contract) =
            parse_args(["a.wasm", "b.wasm"].iter().map(|s| s.to_string()))
                .expect("the two-argument form must keep working");
        assert_eq!(
            (input.as_str(), output.as_str(), contract.as_deref()),
            ("a.wasm", "b.wasm", None)
        );

        let (input, output, contract) = parse_args(
            ["a.wasm", "b.wasm", encode::BUS_V2_CONTRACT]
                .iter()
                .map(|s| s.to_string()),
        )
        .expect("the three-argument form must keep working");
        assert_eq!(
            (input.as_str(), output.as_str(), contract),
            (
                "a.wasm",
                "b.wasm",
                Some(encode::BUS_V2_CONTRACT.to_string())
            )
        );
    }

    #[test]
    fn parse_args_refuses_an_argument_after_the_contract() {
        let err = parse_args(
            ["a.wasm", "b.wasm", encode::BUS_V2_CONTRACT, "extra.txt"]
                .iter()
                .map(|s| s.to_string()),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("unexpected argument") && err.contains("extra.txt"),
            "the refusal must name the unexpected argument, got: {err}"
        );
    }

    #[test]
    fn parse_args_still_reports_missing_arguments() {
        let err = parse_args(std::iter::empty()).unwrap_err().to_string();
        assert!(err.contains("missing input"), "got: {err}");

        let err = parse_args(["a.wasm"].iter().map(|s| s.to_string()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing output"), "got: {err}");
    }
}
