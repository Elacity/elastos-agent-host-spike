//! How large an app may be. The number stands in `elastos/perf-budgets.json`, the one table of
//! Home's limits; `scripts/perf-gate.py` holds every installed app to the same line.

/// A number as people read it: 2,097,152.
pub(super) fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut said = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            said.push(',');
        }
        said.push(digit);
    }
    said
}

fn plural(number: u64, one: &str) -> String {
    let end = if number == 1 { "" } else { "s" };
    format!("{} {one}{end}", grouped(number))
}

const MIB: u64 = 1024 * 1024;

fn limit_mib() -> anyhow::Result<u64> {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("../../../../perf-budgets.json"))?;
    table["standard_app_package_mib"].as_u64().ok_or_else(|| {
        anyhow::anyhow!("elastos/perf-budgets.json does not say how large an app may be")
    })
}

/// Refuses an app whose files together pass the limit, and tells its maker what takes the room.
/// `files` are all files of the finished app, as Home installs them.
pub(super) fn check(mut files: Vec<(String, u64)>) -> anyhow::Result<()> {
    let mib = limit_mib()?;
    let limit = mib * MIB;
    let whole = files
        .iter()
        .fold(0u64, |sum, (_, size)| sum.saturating_add(*size));
    if whole <= limit {
        return Ok(());
    }
    files.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    let largest: Vec<_> = files
        .iter()
        .take(5)
        .map(|(name, size)| format!("{name} {}", plural(*size, "byte")))
        .collect();
    anyhow::bail!(
        say!("cli.this_app_is_too_large"),
        whole = plural(whole, "byte"),
        more = plural(whole - limit, "byte"),
        mib = mib,
        limit = plural(limit, "byte"),
        largest = largest.join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::{check, grouped, limit_mib, MIB};

    #[test]
    fn the_limit_is_the_one_of_the_table_and_holds_to_the_byte() {
        assert_eq!(limit_mib().unwrap(), 2);
        let app = |size| check(vec![("a.wasm".into(), size), ("capsule.json".into(), 1)]);
        app(2 * MIB - 1).unwrap();
        app(2 * MIB).unwrap_err();
        app(u64::MAX).unwrap_err();
    }

    #[test]
    fn a_large_number_is_told_in_groups() {
        for (number, said) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (2097153, "2,097,153"),
        ] {
            assert_eq!(grouped(number), said);
        }
    }
}
