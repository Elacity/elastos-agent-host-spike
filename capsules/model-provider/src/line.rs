//! The line in which questions wait for a model of this Home.
//!
//! These models share one engine, which gives one answer at a time. A question
//! that finds it at work stays, in the order in which the questions came, and its
//! own time begins with its turn. An online model takes a fixed number of
//! questions at once, and one more is refused.
use crate::adapters::{LiveAdapterExecutor, WorkerControl};
use crate::config::{AdapterConfig, ConfiguredOffer};
use crate::contract::ProviderFault;
use crate::journal::{RunJournal, StoredRun};
use crate::local_llama::{LocalLlamaEngines, LocalLlamaFault, LocalRun};
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};
use tokio::sync::{AcquireError, OwnedSemaphorePermit};

/// How many questions wait for one model at most, and how many of them come from
/// one app or agent of one person. So nobody fills the line alone.
const MOST_WAITING: usize = 8;
const MOST_WAITING_OF_ONE: usize = 3;

/// A place in the line. It is taken in the moment of asking and leads to the
/// engine from there, so a later question never comes first, whatever this one
/// does meanwhile. Who lets it go leaves the line.
pub(crate) enum PlaceInLine {
    Turn(Result<OwnedSemaphorePermit, AcquireError>),
    Waits(Pin<Box<dyn Future<Output = Result<OwnedSemaphorePermit, AcquireError>> + Send>>),
}

impl PlaceInLine {
    pub(crate) fn waits(&self) -> bool {
        matches!(self, Self::Waits(_))
    }
}

impl LocalLlamaEngines {
    pub(crate) fn stand_in_line(&self) -> PlaceInLine {
        let turn = self.execution.clone().acquire_owned();
        // The first look is what puts it into the line, so nothing may skip it.
        let mut turn = Box::pin(tokio::task::unconstrained(turn));
        match turn.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(turn) => PlaceInLine::Turn(turn),
            Poll::Pending => PlaceInLine::Waits(turn),
        }
    }

    /// Waits for the turn of this place.
    pub(crate) async fn turn_of(&self, place: PlaceInLine) -> Result<LocalRun, LocalLlamaFault> {
        let turn = match place {
            PlaceInLine::Turn(turn) => turn,
            PlaceInLine::Waits(turn) => turn.await,
        };
        Ok(self
            .begin_turn(turn.map_err(|_| LocalLlamaFault::Failed)?)
            .await)
    }

    #[cfg(test)]
    pub(crate) async fn begin_run(&self) -> Result<LocalRun, LocalLlamaFault> {
        self.turn_of(self.stand_in_line()).await
    }
}

impl RunJournal {
    /// Whether a new run, on record by now, can go on beside the others. `line`
    /// is the line for the engine without the new run. All local models share
    /// it, and its first question does not wait: it is being answered.
    pub(crate) fn has_room(
        &self,
        offer: &ConfiguredOffer,
        new: &StoredRun,
        line: &[String],
    ) -> Result<bool, ProviderFault> {
        if !matches!(offer.adapter, AdapterConfig::LocalLlamaCppText { .. }) {
            let at_once = offer.policy.concurrency_limit as usize;
            return Ok(self.active_run_count(&offer.id)? <= at_once);
        }
        let asker = &new.runtime_binding;
        let mut open = BTreeMap::new();
        self.visit_runs(|_, run, _| {
            if !run.status.is_terminal() {
                let same = run.runtime_binding.principal_id == asker.principal_id
                    && run.runtime_binding.capsule_id == asker.capsule_id;
                open.insert(run.run_id.clone(), (run.offer.id == offer.id, same));
            }
            Ok(())
        })?;
        let waiting = line.iter().filter_map(|run| open.get(run)).skip(1);
        let of_one: Vec<bool> = (waiting.filter(|(here, _)| *here))
            .map(|(_, same)| *same)
            .collect();
        Ok(of_one.len() < MOST_WAITING
            && of_one.iter().filter(|same| **same).count() < MOST_WAITING_OF_ONE)
    }
}

impl LiveAdapterExecutor {
    /// The runs in the line, in their order.
    pub(crate) fn runs_in_line(&self) -> Vec<String> {
        let workers = self.workers.lock().unwrap();
        let mut line: Vec<_> = (workers.iter())
            .filter(|(_, record)| {
                matches!(
                    record.control,
                    WorkerControl::LocalText { in_line: true, .. }
                )
            })
            .map(|(run, record)| (record.generation, run.clone()))
            .collect();
        line.sort_unstable();
        line.into_iter().map(|(_, run)| run).collect()
    }

    /// Says in the answer to a look how many questions are before this one, as
    /// `ahead`. The one that is being answered has none and says nothing.
    pub(crate) fn add_place_in_line(&self, run_id: &str, page: &mut Value) {
        let line = self.runs_in_line();
        let ahead = line.iter().position(|run| run == run_id).unwrap_or(0);
        if let Some(page) = page.get_mut("data").filter(|_| ahead > 0) {
            page["ahead"] = ahead.into();
        }
    }
}
