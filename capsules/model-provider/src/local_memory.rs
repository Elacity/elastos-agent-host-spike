pub(crate) use elastos_common::host_memory::MemoryPressure;
pub(crate) type MemoryPressureReader = fn() -> MemoryPressure;
/// The level a running local model watches; a fixed fixture reading reports none.
pub(crate) fn memory_pressure() -> MemoryPressure {
    #[cfg(debug_assertions)]
    if test_free_memory().is_some() {
        return MemoryPressure::NotReported;
    }
    elastos_common::host_memory::observe_memory_pressure(std::env::consts::OS)
}

#[cfg(debug_assertions)]
fn test_free_memory() -> Option<u64> {
    std::env::var("ELASTOS_MODEL_PROVIDER_TEST_FREE_MEMORY")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
}

pub(crate) use elastos_common::local_engine::counted_input_tokens;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_counts_a_repeated_prefix() {
        assert_eq!(counted_input_tokens(100, 0), Some(100));
        assert_eq!(counted_input_tokens(100, 24), Some(124));
        assert_eq!(counted_input_tokens(u64::MAX, 1), None);
    }
}
