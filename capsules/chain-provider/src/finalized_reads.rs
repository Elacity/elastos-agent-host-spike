use super::FinalizedObservation;

/// Read a batch together and return the answers in source order.
pub(super) fn read_sources_in_parallel<T: Send>(
    sources: &[String],
    read: &(impl Fn(&str) -> T + Sync),
) -> Vec<T> {
    let Some((first, remaining)) = sources.split_first() else {
        return Vec::new();
    };
    std::thread::scope(|scope| {
        let calls = remaining
            .iter()
            .map(|url| scope.spawn(|| read(url)))
            .collect::<Vec<_>>();
        let first_reading = read(first);
        std::iter::once(first_reading)
            .chain(
                calls
                    .into_iter()
                    .map(|call| call.join().expect("chain observation panicked")),
            )
            .collect()
    })
}

/// R47: a corroborated read has what it needs once two observations agree on
/// the same finalized block hash and the same tuple. Asking further sources
/// then only multiplies load on public RPCs that rate-limit.
pub(super) fn two_observations_agree<T>(observed: &[(String, T)]) -> bool
where
    T: FinalizedObservation + PartialEq,
{
    observed.iter().enumerate().any(|(index, (_, first))| {
        observed[index + 1..].iter().any(|(_, second)| {
            first.finalized_block_hash() == second.finalized_block_hash() && first == second
        })
    })
}

/// R32 / SM-I5: independent evidence sources legitimately lag each other by
/// a block or more in what they consider finalized (finality is monotone,
/// so the lowest finalized head is final on every source). When the sources'
/// finalized heads do not already agree, this pins every source to the
/// lowest finalized block among them and asks `refetch_at` to re-observe
/// each one there -- the block must be canonical there by hash -- so the
/// corroboration that follows compares the same finalized state everywhere
/// instead of requiring the sources to race finality into agreement.
///
/// Shared by the rights read and by the item / kid-binding / item-offers
/// reads so the algorithm exists exactly once.
///
/// A source that already stands at that block has answered for it, so it is
/// not asked again, and the others are asked together. On Base two sources
/// stand at different blocks in about a third of all reads.
pub(super) fn pin_to_lowest_finalized<T, F>(observed: &[(String, T)], refetch_at: F) -> Vec<T>
where
    T: FinalizedObservation + Clone + Send + Sync,
    F: Fn(&str, &T) -> Option<T> + Sync,
{
    let Some(pin) = lowest_finalized_pin(observed) else {
        return observed
            .iter()
            .map(|(_, observation)| observation.clone())
            .collect();
    };
    let stands_there = |observation: &T| {
        observation.finalized_block_number() == pin.finalized_block_number()
            && observation.finalized_block_hash() == pin.finalized_block_hash()
    };
    let elsewhere = observed
        .iter()
        .filter(|(_, observation)| !stands_there(observation))
        .map(|(rpc_url, _)| rpc_url.clone())
        .collect::<Vec<_>>();
    let mut repinned =
        read_sources_in_parallel(&elsewhere, &|rpc_url| refetch_at(rpc_url, &pin)).into_iter();
    observed
        .iter()
        .filter_map(|(_, observation)| {
            if stands_there(observation) {
                Some(observation.clone())
            } else {
                repinned.next().flatten()
            }
        })
        .collect()
}

/// The block [`pin_to_lowest_finalized`] re-observes every source at, or
/// `None` when the observations stand as they are: fewer than two, or
/// finalized heads that already agree. The rights read, which re-observes its
/// sources together, decides with this same rule.
pub(super) fn lowest_finalized_pin<T>(observed: &[(String, T)]) -> Option<T>
where
    T: FinalizedObservation + Clone,
{
    if observed.len() < 2 {
        return None;
    }
    let reference = &observed[0].1;
    let heads_agree = observed[1..].iter().all(|(_, observation)| {
        observation.finalized_block_number() == reference.finalized_block_number()
            && observation.finalized_block_hash() == reference.finalized_block_hash()
    });
    if heads_agree {
        return None;
    }
    observed
        .iter()
        .map(|(_, observation)| observation)
        .min_by_key(|observation| observation.finalized_block_number())
        .cloned()
}
