//! Every rule of the journal, one after another on the same journals. Until
//! the agent moved to Bus v2, its program made these checks at each start. The
//! single rules have tests of their own in `lib.rs`; here they have to hold
//! together, through turns, shortenings, crashes and children.

use super::*;

/// What did not hold.
struct Broken(String);

/// Showing a plan calls nothing, so nobody is there to answer.
struct Silent;

impl ResourceBus for Silent {
    fn request_grant(&mut self, _: &str, _: &str, _: &str) -> Result<String, BusFailure> {
        Err(BusFailure::Denied)
    }

    fn invoke(&mut self, _: &str, _: &str, _: &[u8], _: &str) -> Result<Vec<u8>, BusFailure> {
        Err(BusFailure::Denied)
    }
}

#[test]
fn the_rules_of_the_journal_hold_together_in_one_run() {
    if let Err(Broken(why)) = whole_fold() {
        panic!("{why}");
    }
}

fn whole_fold() -> Result<(), Broken> {
    let mut journal = two_turns();
    let visible = derive(&journal.events);
    let head = system_head(&visible)
        .filter(|text| text.as_bytes() == SYSTEM_HEAD.as_bytes())
        .map(|text| text.to_string());
    let Some(head) = head else {
        return Err(Broken(
            "system head changed during the second turn".to_string(),
        ));
    };
    if journal.epoch != 1 || visible.len() != 5 {
        return Err(Broken("the second turn started a new series".to_string()));
    }
    admit_tool_result(&mut journal, &"x".repeat(200));
    admit_tool_result(&mut journal, "ok");
    let summary_input = shadowed_summary_input(&journal);
    let long_result_shortened = prune_tool_results(&mut journal) == 1
        && journal.epoch == 1
        && journal.events[0].text == head
        && journal.events.iter().any(|node| {
            node.role == Role::ToolResult
                && node.text.ends_with('…')
                && node.text.chars().count() == 41
        })
        && journal
            .events
            .iter()
            .any(|node| node.role == Role::ToolResult && node.text == "ok")
        && summary_input.as_deref().is_some_and(|text| {
            text.starts_with(SYSTEM_HEAD)
                && text.contains(&"x".repeat(200))
                && !text.contains(COMPACTION_SUMMARY)
        });
    let after_prune = shadowed_summary_input(&journal);
    if !long_result_shortened
        || after_prune.as_deref().is_none_or(|text| {
            !text.starts_with(SYSTEM_HEAD)
                || !text.contains('…')
                || text.contains(&"x".repeat(200))
                || !text.contains("ok")
                || text.contains(COMPACTION_SUMMARY)
        })
    {
        return Err(Broken(
            "a large tool result was not shortened before the summary".to_string(),
        ));
    }
    if compact(&mut journal, "/tmp")
        || compact(&mut journal, "localhost://Users/self/../secret")
        || journal.epoch != 1
        || !compact(&mut journal, COMPACTION_SUMMARY)
    {
        return Err(Broken("compaction did not shrink the journal".to_string()));
    }
    let visible = derive(&journal.events);
    let head_kept = visible
        .first()
        .is_some_and(|node| node.text.as_bytes() == head.as_bytes());
    let summary_follows = visible.get(1).is_some_and(|node| {
        node.role == Role::User
            && node.source == NodeSource::CompactionCheckpoint
            && node.text == COMPACTION_SUMMARY
    });
    if !(head_kept && summary_follows && visible.len() == 2 && journal.epoch == 2) {
        return Err(Broken("compaction shadowed the system head".to_string()));
    }
    if compact(&mut journal, COMPACTION_SUMMARY) {
        return Err(Broken("a second compaction changed the series".to_string()));
    }
    let epoch = journal.epoch;
    let before_read = model_bytes(&journal.events);
    // This read check stays on the owner-area path. It is not the submitted plan.
    let read_resource = "localhost://Users/self/Documents/note.txt";
    let read_id = propose_read(&mut journal, read_resource);
    if authorize(&mut journal, read_id, None).is_ok()
        || !grant_refusal_is(&journal.events, "no grant", read_resource)
        || step_state(&journal, read_id) != Some(StepState::Denied)
        || dispatch(&mut journal, read_id)
        || journal.epoch != epoch
        || model_bytes(events_under_grant_refusal(&journal.events)).as_ref() != before_read.as_ref()
    {
        return Err(Broken("a read with no grant was executed".to_string()));
    }
    let after_read_refusal = model_bytes(&journal.events);
    let held = propose_step(&mut journal);
    if !cancel(&mut journal, held)
        || step_state(&journal, held) != Some(StepState::Cancelled)
        || cancel(&mut journal, held)
        || dispatch(&mut journal, held)
        || note_crash(&mut journal, held)
        || journal.epoch != epoch
        || model_bytes(&journal.events).as_ref() != after_read_refusal.as_ref()
    {
        return Err(Broken("a cancelled step was dispatched".to_string()));
    }
    let len_before_snap = journal.events.len();
    if !admit_snapshot(
        &mut journal,
        "localhost://Users/self",
        "2026-10-12T13:44:00Z",
        "localhost://Users/self/Documents/note.txt",
    ) || journal.epoch != epoch
        || journal.events.first().map(|node| node.text.as_str()) != Some(head.as_str())
        || journal.events.first().map(|node| node.source.clone()) != Some(NodeSource::Head)
        || journal.events.len() != len_before_snap + 3
        || journal.events[len_before_snap..]
            .iter()
            .any(|node| node.role != Role::User || node.source != NodeSource::Snapshot)
        || admit_snapshot(&mut journal, "", "2026-10-12T13:44:00Z", "note")
        || admit_snapshot(
            &mut journal,
            "/tmp",
            "2026-10-12T13:44:00Z",
            "localhost://Users/self/Documents/note.txt",
        )
        || admit_snapshot(
            &mut journal,
            "localhost://Users/self",
            "2026-10-12T13:44:00Z",
            "/tmp/secret",
        )
        || journal.events.len() != len_before_snap + 3
    {
        return Err(Broken("a snapshot rewrote the head".to_string()));
    }
    let saved = checkpoint(&journal)
        .ok_or_else(|| Broken("checkpoint could not be recorded".to_string()))?;
    let pending = propose_step(&mut journal);
    if !cancel(&mut journal, pending)
        || dispatch(&mut journal, pending)
        || journal.epoch != epoch
        || model_bytes(&journal.events).as_ref() != Some(&saved)
    {
        return Err(Broken("cancel after a checkpoint dispatched".to_string()));
    }
    let prepared = propose_step(&mut journal);
    let before_crash = checkpoint(&journal)
        .ok_or_else(|| Broken("checkpoint could not be recorded".to_string()))?;
    if !note_crash(&mut journal, prepared)
        || step_state(&journal, prepared) != Some(StepState::NotStarted)
        || dispatch(&mut journal, prepared)
        || model_bytes(&journal.events).as_ref() != Some(&before_crash)
    {
        return Err(Broken("a crash before dispatch was retried".to_string()));
    }
    let sent = propose_step(&mut journal);
    let before_send = checkpoint(&journal)
        .ok_or_else(|| Broken("checkpoint could not be recorded".to_string()))?;
    if authorize(&mut journal, sent, Some("fixture-grant")).is_err()
        || !dispatch(&mut journal, sent)
        || cancel(&mut journal, sent)
        || step_state(&journal, sent) != Some(StepState::Dispatched)
        || !note_crash(&mut journal, sent)
        || step_state(&journal, sent) != Some(StepState::SettlementUnknown)
        || dispatch(&mut journal, sent)
        || model_bytes(&journal.events).as_ref() != Some(&before_send)
    {
        return Err(Broken("settlement_unknown was retried".to_string()));
    }
    let len_before_skill = journal.events.len();
    let skill = "Prefer the Runtime grant.";
    if admit_skill(&mut journal, skill).is_err()
        || journal.epoch != epoch
        || journal.events.first().map(|node| node.text.as_str()) != Some(head.as_str())
        || journal.events.len() != len_before_skill + 1
        || journal.events.last().map(|node| node.source.clone()) != Some(NodeSource::Skill)
        || admit_skill(&mut journal, "").is_ok()
        || admit_skill(&mut journal, &"x".repeat(4_001)).is_ok()
        || admit_skill(&mut journal, "/tmp").is_ok()
        || journal.events.len() != len_before_skill + 1
    {
        return Err(Broken("a skill rewrote the head".to_string()));
    }
    let mut folded = journal.clone();
    // This repeat-compaction check concerns the retained snapshot and
    // skill. The earlier denied read added a separate refusal record.
    folded.events.retain(|node| !is_refusal_record(node));
    let folded_epoch = folded.epoch;
    if compact(&mut folded, COMPACTION_SUMMARY)
        || folded.epoch != folded_epoch
        || folded.events.get(1).map(|node| node.role) != Some(Role::User)
        || folded.events.get(1).map(|node| node.source.clone())
            != Some(NodeSource::CompactionCheckpoint)
        || folded.events.first().map(|node| node.text.as_str()) != Some(head.as_str())
        || !folded
            .events
            .iter()
            .any(|node| node.source == NodeSource::Skill && node.text == skill)
        || !folded.events.iter().any(|node| {
            node.source == NodeSource::Snapshot && node.text == "localhost://Users/self"
        })
        || !folded
            .events
            .iter()
            .any(|node| node.source == NodeSource::Snapshot && node.text == "2026-10-12T13:44:00Z")
        || !folded.events.iter().any(|node| {
            node.source == NodeSource::Snapshot
                && node.text == "localhost://Users/self/Documents/note.txt"
        })
    {
        return Err(Broken("a workspace snapshot was summarised".to_string()));
    }
    let mut read_skill = journal.clone();
    let skill_file = "localhost://Users/self/Projects/demo/SKILL.md";
    let skill_cid = hex_digest(&sha256(skill.as_bytes()));
    if !observe(&mut read_skill, skill_file, 1, skill)
        || admit_skill_from_read(&mut read_skill, skill_file, 1, &skill_cid).is_err()
        || read_skill.events.last().map(|node| node.source.clone()) != Some(NodeSource::Skill)
        || admit_skill_from_read(
            &mut read_skill,
            skill_file,
            1,
            &hex_digest(&sha256(b"other")),
        )
        .is_ok()
        || admit_skill_from_read(&mut read_skill, skill_file, 2, &skill_cid).is_ok()
        || read_skill.events.len() != journal.events.len() + 2
    {
        return Err(Broken(
            "a read-named skill was admitted without its observation".to_string(),
        ));
    }
    let visible = derive(&journal.events);
    if journal.epoch != 2 || system_head(&visible) != Some(head.as_str()) {
        return Err(Broken("a crash started a new series".to_string()));
    }
    let recorded = model_bytes(&visible)
        .ok_or_else(|| Broken("journal bytes could not be recorded".to_string()))?;
    let restored =
        replay(&recorded).ok_or_else(|| Broken("recorded journal did not replay".to_string()))?;
    if model_bytes(&restored).as_ref() != Some(&recorded)
        || restored.first().map(|node| node.text.as_str()) != Some(head.as_str())
    {
        return Err(Broken("replay changed the model bytes".to_string()));
    }
    let epoch_before_turn = journal.epoch;
    let turn_id = open_turn(&mut journal);
    if turn_id == epoch_before_turn
        || journal.epoch != epoch_before_turn
        || journal.turns.len() != 1
        || journal.turns[0].id != turn_id
        || !journal.turns[0].steps.is_empty()
        || model_bytes(&journal.events).as_ref() != Some(&recorded)
    {
        return Err(Broken("opening a turn changed the series".to_string()));
    }
    let first_step = open_step(&mut journal, turn_id);
    let second_step = open_step(&mut journal, turn_id);
    let missing_turn = open_step(&mut journal, turn_id.saturating_add(1));
    let (Some(first_step), Some(second_step)) = (first_step, second_step) else {
        return Err(Broken("a step opened without a turn".to_string()));
    };
    let mut mixed = journal.events.clone();
    mixed.extend(journal.markers.clone());
    let view = derive(&mixed);
    let marker_bytes = model_bytes(&journal.markers)
        .ok_or_else(|| Broken("marker bytes could not be recorded".to_string()))?;
    let restored_markers =
        replay(&marker_bytes).ok_or_else(|| Broken("marker bytes did not replay".to_string()))?;
    if missing_turn.is_some()
        || first_step == second_step
        || journal.epoch != epoch_before_turn
        || journal.turns[0].steps != [first_step, second_step]
        || step_state(&journal, first_step) != Some(StepState::Prepared)
        || step_state(&journal, second_step) != Some(StepState::Prepared)
        || model_bytes(&journal.events).as_ref() != Some(&recorded)
        || view.len() != journal.events.len()
        || view.iter().any(|node| {
            matches!(
                node.source,
                NodeSource::TurnMarker | NodeSource::StepMarker(_)
            )
        })
        || !derive(&journal.markers).is_empty()
        || restored_markers != journal.markers
    {
        return Err(Broken("a turn marker entered the model view".to_string()));
    }
    let epoch_before_roles = journal.epoch;
    let head_before_roles = journal.events.first().map(|node| node.text.clone());
    admit_assistant(&mut journal, "");
    admit_assistant(&mut journal, "The head stays.");
    admit_tool_result(&mut journal, "The result is recorded.");
    let role_bytes = model_bytes(&journal.events)
        .ok_or_else(|| Broken("role bytes could not be recorded".to_string()))?;
    let restored_roles =
        replay(&role_bytes).ok_or_else(|| Broken("role bytes did not replay".to_string()))?;
    let assistants: Vec<&str> = restored_roles
        .iter()
        .filter(|node| node.role == Role::Assistant)
        .map(|node| node.text.as_str())
        .collect();
    let tool = restored_roles
        .iter()
        .find(|node| node.role == Role::ToolResult);
    let view = derive(&journal.events);
    let spoken: Vec<&str> = view
        .iter()
        .filter(|node| node.role == Role::Assistant)
        .map(|node| node.text.as_str())
        .collect();
    if journal.epoch != epoch_before_roles
        || journal.events.first().map(|node| node.text.as_str()) != head_before_roles.as_deref()
        || restored_roles != journal.events
        || assistants != ["", "The head stays."]
        || tool.is_none_or(|node| node.text != "The result is recorded.")
        || spoken != ["The head stays."]
        || !view.iter().any(|node| node.role == Role::ToolResult)
        || view
            .iter()
            .any(|node| node.role == Role::Assistant && node.text.is_empty())
        || !role_bytes.contains(&role_tag(Role::Assistant))
        || !role_bytes.contains(&role_tag(Role::ToolResult))
    {
        return Err(Broken(
            "an empty assistant line entered the model view".to_string(),
        ));
    }
    let waiting = second_step;
    if !record_tool_result(&mut journal, first_step, "The step result is recorded.")
        || record_tool_result(&mut journal, first_step, "a second result")
        || record_tool_result(&mut journal, 0, "a missing step")
        || journal
            .steps
            .iter()
            .find(|step| step.id == waiting)
            .is_none_or(|step| step.has_result)
        || journal.epoch != epoch_before_roles
    {
        return Err(Broken("a step with no result left the log".to_string()));
    }
    let result_bytes = model_bytes(&journal.events)
        .ok_or_else(|| Broken("tool result bytes could not be recorded".to_string()))?;
    let restored_results = replay(&result_bytes)
        .ok_or_else(|| Broken("tool result bytes did not replay".to_string()))?;
    let result_view = derive(&journal.events);
    let mut mixed = journal.events.clone();
    mixed.extend(journal.markers.clone());
    if restored_results != journal.events
        || !result_view.iter().any(|node| {
            node.role == Role::ToolResult && node.text == "The step result is recorded."
        })
        || derive(&mixed).iter().any(|node| {
            matches!(
                node.source,
                NodeSource::TurnMarker | NodeSource::StepMarker(_)
            )
        })
        || !journal
            .markers
            .iter()
            .any(|node| node.source == NodeSource::StepMarker(waiting) && node.text.is_empty())
        || replay(&model_bytes(&journal.markers).unwrap_or_default()).as_ref()
            != Some(&journal.markers)
    {
        return Err(Broken(
            "a step with no result entered the model view".to_string(),
        ));
    }
    let mut open = two_turns();
    let saved_events = open.events.clone();
    let saved_epoch = open.epoch;
    let kept = || Broken("a crash during compaction kept the summary".to_string());
    if !begin_compact(&mut open, COMPACTION_SUMMARY)
        || !open.compaction_open
        || open.events != saved_events
        || open.epoch != saved_epoch
    {
        return Err(kept());
    }
    if !note_crash_during_compact(&mut open)
        || open.compaction_open
        || open.compact_backup.is_some()
        || open.compact_pending.is_some()
        || open.events != saved_events
        || open.epoch != saved_epoch
    {
        return Err(kept());
    }
    // Nothing is open now, so there is no crash to note and nothing to commit.
    if note_crash_during_compact(&mut open) || commit_compact(&mut open) {
        return Err(kept());
    }
    if !compact(&mut open, COMPACTION_SUMMARY)
        || open.compaction_open
        || open.epoch != saved_epoch + 1
        || open.events.get(1).map(|node| node.source.clone())
            != Some(NodeSource::CompactionCheckpoint)
    {
        return Err(kept());
    }
    if commit_compact(&mut open) {
        return Err(kept());
    }
    let summary_before = checkpoint(&journal)
        .ok_or_else(|| Broken("the summary checkpoint could not be recorded".to_string()))?;
    let summary_model = "localhost://Models/compaction";
    let summary_step =
        propose_compact_summary(&mut journal, summary_model, &["the person greeted"])
            .map_err(|_| Broken("a compaction summary request was refused".to_string()))?;
    let prompt = compact_summary_prompt(&journal, summary_step)
        .ok_or_else(|| Broken("the summary request text was not built".to_string()))?;
    let summary_step_ok = journal
        .steps
        .iter()
        .find(|step| step.id == summary_step)
        .is_some_and(|step| {
            step.kind == ProposalKind::Hosted
                && step.resource == summary_model
                && step.grant.is_none()
                && step.state == StepState::Prepared
                && step.argv == ["the person greeted".to_string()]
        });
    if !summary_step_ok
        || !prompt.starts_with("Summarise the history after the system head")
        || !prompt.contains(SYSTEM_HEAD)
        || !prompt.contains(COMPACTION_SUMMARY)
        || !prompt.contains("the person greeted")
        || checkpoint(&journal).as_ref() != Some(&summary_before)
        || authorize(&mut journal, summary_step, None).is_ok()
        || !grant_refusal_is(&journal.events, "no grant", summary_model)
        || step_state(&journal, summary_step) != Some(StepState::Denied)
        || dispatch(&mut journal, summary_step)
        || model_bytes(events_under_grant_refusal(&journal.events)).as_ref()
            != Some(&summary_before)
    {
        return Err(Broken(
            "a compaction summary did not use the hosted model path".to_string(),
        ));
    }
    let mut recorded = journal.clone();
    let recorded_model = "localhost://Models/compaction";
    let recorded_step =
        propose_compact_summary(&mut recorded, recorded_model, &["The person greeted"])
            .map_err(|_| Broken("a recorded summary request was refused".to_string()))?;
    let recorded_before = checkpoint(&recorded)
        .ok_or_else(|| Broken("the recorded summary checkpoint could not be taken".to_string()))?;
    let recorded_epoch = recorded.epoch;
    if authorize(&mut recorded, recorded_step, Some("fixture-grant")).is_err()
        || !dispatch(&mut recorded, recorded_step)
        || record_compact_summary(
            &mut recorded,
            recorded_step,
            Ok(format!("{} The person greeted", "x".repeat(10_000))),
        ) != Err("summary does not shrink")
        || checkpoint(&recorded).as_ref() != Some(&recorded_before)
        || recorded.epoch != recorded_epoch
    {
        return Err(Broken(
            "a non-shrinking model summary was recorded".to_string(),
        ));
    }
    let good_answer = "The person greeted the reader.";
    let good_step = propose_compact_summary(&mut recorded, recorded_model, &["The person greeted"])
        .map_err(|_| Broken("a recorded summary request was refused".to_string()))?;
    if authorize(&mut recorded, good_step, Some("fixture-grant")).is_err()
        || !dispatch(&mut recorded, good_step)
        || record_compact_summary(&mut recorded, good_step, Ok(good_answer.to_string())).is_err()
        || recorded.events.first() != journal.events.first()
        || recorded.events.get(1).is_none_or(|node| {
            node.source != NodeSource::CompactionCheckpoint || node.text != good_answer
        })
        || !recorded
            .events
            .iter()
            .any(|node| node.source == NodeSource::Skill)
        || recorded.epoch != recorded_epoch + 1
    {
        return Err(Broken("a model summary was not recorded once".to_string()));
    }
    // The submitted document. UsersAI/self is the root the Runtime gives this agent.
    let resource = "localhost://UsersAI/self/Documents/note.txt";
    let mut seen = empty_journal();
    if !observe(&mut seen, resource, 1, "one line")
        || observe(&mut seen, "", 1, "one line")
        || observe(
            &mut seen,
            "localhost://Users/self/Documents/a note.txt",
            1,
            "one line",
        )
        || seen.epoch != 0
        || seen.events.len() != 1
    {
        return Err(Broken("an observation rewrote the series".to_string()));
    }
    let seen_bytes = model_bytes(&seen.events)
        .ok_or_else(|| Broken("observation bytes could not be recorded".to_string()))?;
    let restored_seen = replay(&seen_bytes)
        .ok_or_else(|| Broken("observation bytes did not replay".to_string()))?;
    if !observe(&mut seen, resource, 2, "two lines")
        || seen.events.len() != 2
        || current_observation(&restored_seen, resource)
            .is_none_or(|row| row.version != 1 || row.text_hash != sha256(b"one line"))
        || current_observation(&seen.events, resource).is_none_or(|row| row.version != 2)
        || !derive(&seen.events).is_empty()
        || replay(&model_bytes(&seen.events).unwrap_or_default()).as_ref() != Some(&seen.events)
    {
        return Err(Broken("replay lost the observation".to_string()));
    }
    let before_edit = seen.events.clone();
    let epoch_before_edit = seen.epoch;
    if propose_edit(
        &mut seen,
        "localhost://Users/self/Documents/other.txt",
        "two",
        "three",
        Some(2),
    )
    .is_ok()
        || propose_edit(&mut seen, resource, "two", "three", Some(1)).is_ok()
        || propose_edit(&mut seen, resource, "two", "three", None).is_ok()
        || propose_edit(&mut seen, resource, "", "three", Some(2)).is_ok()
        || !seen.steps.is_empty()
        || without_refusal_records(&seen.events) != before_edit
        || seen
            .events
            .iter()
            .filter(|node| is_refusal_record(node))
            .count()
            != 4
        || seen.epoch != epoch_before_edit
    {
        return Err(Broken("an unread edit created a step".to_string()));
    }
    let edit = propose_edit(&mut seen, resource, "two", "three", Some(2))
        .map_err(|_| Broken("a current edit was refused".to_string()))?;
    // The fixed planner's prepared step is also this run's fallback plan:
    // when the model path is unavailable the guest submits this step.
    let fixed_plan = preview_document_plan(&mut Silent, &seen, edit)
        .map_err(|reason| Broken(reason.to_string()))?;
    let step = seen
        .steps
        .iter()
        .find(|step| step.id == edit)
        .ok_or_else(|| Broken("the edit step was not recorded".to_string()))?;
    if seen.steps.len() != 1
        || step.state != StepState::Prepared
        || step.kind != ProposalKind::Edit
        || step.resource != resource
        || step.old != "two"
        || step.new != "three"
        || step.has_result
        || without_refusal_records(&seen.events) != before_edit
        || seen.epoch != epoch_before_edit
    {
        return Err(Broken("an edit proposal wrote the resource".to_string()));
    }
    if !observe(&mut seen, resource, 3, "alpha alpha beta") {
        return Err(Broken("a later observation was refused".to_string()));
    }
    let steps_before = seen.steps.len();
    let events_before = seen.events.clone();
    if propose_edit(&mut seen, resource, "alpha", "one", Some(3)).is_ok()
        || propose_edit(&mut seen, resource, "gamma", "one", Some(3)).is_ok()
        || seen.steps.len() != steps_before
        || without_refusal_records(&seen.events) != without_refusal_records(&events_before)
        || seen.events.len() != events_before.len() + 2
    {
        return Err(Broken(
            "an edit whose old text was not unique created a step".to_string(),
        ));
    }
    let unique = propose_edit(&mut seen, resource, "beta", "one", Some(3))
        .map_err(|_| Broken("a unique edit was refused".to_string()))?;
    let replayed = replay(&model_bytes(&seen.events).unwrap_or_default())
        .ok_or_else(|| Broken("observation bytes did not replay".to_string()))?;
    if seen.steps.len() != steps_before + 1
        || without_refusal_records(&seen.events) != without_refusal_records(&events_before)
        || step_state(&seen, unique) != Some(StepState::Prepared)
        || read_observation(replayed.first().unwrap_or(&seen.events[0]))
            .is_none_or(|row| row.version != 1)
        || current_observation(&replayed, resource).is_none_or(|row| row.version != 3)
    {
        return Err(Broken("replay lost an older observation".to_string()));
    }
    let mut writes = empty_journal();
    // Write checks stay on the owner-area path. They are not the submitted plan.
    let file = "localhost://Users/self/Documents/note.txt";
    if !observe(&mut writes, file, 1, "alpha beta") {
        return Err(Broken("the write target was not observed".to_string()));
    }
    let first = propose_edit(&mut writes, file, "alpha", "one", Some(1))
        .map_err(|_| Broken("the first write was refused".to_string()))?;
    let second = propose_edit(&mut writes, file, "beta", "two", Some(1))
        .map_err(|_| Broken("the second write was refused".to_string()))?;
    let first_effect = writes
        .steps
        .iter()
        .find(|step| step.id == first)
        .map(|step| step.effect_id);
    let second_effect = writes
        .steps
        .iter()
        .find(|step| step.id == second)
        .map(|step| step.effect_id);
    let events_before = writes.events.clone();
    if first_effect != Some(first)
        || second_effect != Some(second)
        || first_effect == second_effect
        || dispatch(&mut writes, second)
        || step_state(&writes, second) != Some(StepState::Prepared)
        || authorize(&mut writes, second, Some("fixture-grant")).is_err()
        || dispatch(&mut writes, second)
        || step_state(&writes, second) != Some(StepState::Prepared)
        || record_tool_result(&mut writes, second, "beta replaced")
        || writes.events != events_before
        || !record_tool_result(&mut writes, first, "alpha replaced")
        || !dispatch(&mut writes, second)
        || step_state(&writes, second) != Some(StepState::Dispatched)
    {
        return Err(Broken(
            "a second write ran before the first result".to_string(),
        ));
    }
    let asked_events = writes.events.clone();
    let asked_text = current_observed_text(&writes.events, file);
    if provider_write_may_be_asked(&writes, first, 1)
        || provider_write_may_be_asked(&writes, second, 2)
        || !provider_write_may_be_asked(&writes, second, 1)
        || writes.events != asked_events
        || current_observed_text(&writes.events, file) != asked_text
        || writes
            .steps
            .iter()
            .find(|step| step.id == second)
            .is_none_or(|step| step.has_result)
    {
        return Err(Broken("a provider write changed the journal".to_string()));
    }
    // Seen range and edit binding: an edit touches only lines that were
    // shown, names the revision it read, and a change of two files is
    // written all or none.
    let mut bound = empty_journal();
    let notes = "localhost://Users/self/Documents/notes.txt";
    let style = "localhost://Users/self/Documents/style.css";
    if !observe_read(&mut bound, notes, 1, "rn-1", Some(2), true, "beta\ngam")
        || !observe_read(&mut bound, style, 1, "rs-1", None, false, "body{}\n")
        || propose_change(
            &mut bound,
            &[EditSpec {
                resource: notes,
                revision: "rn-1",
                old: "gam",
                new: "g",
            }],
        ) != Err((0, "outside the read window"))
        || propose_change(
            &mut bound,
            &[EditSpec {
                resource: style,
                revision: "rs-0",
                old: "body",
                new: "h1",
            }],
        ) != Err((0, "stale revision"))
        || !bound.steps.is_empty()
    {
        return Err(Broken("an unread or stale edit was accepted".to_string()));
    }
    let change = propose_change(
        &mut bound,
        &[
            EditSpec {
                resource: notes,
                revision: "rn-1",
                old: "beta",
                new: "two",
            },
            EditSpec {
                resource: style,
                revision: "rs-1",
                old: "body",
                new: "h1",
            },
        ],
    )
    .map_err(|_| Broken("the change was refused".to_string()))?;
    for id in &change {
        if authorize(&mut bound, *id, Some("fixture-grant")).is_err() || !dispatch(&mut bound, *id)
        {
            return Err(Broken("the change was not dispatched".to_string()));
        }
    }
    let request = edit_request(&mut bound, change[0])
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    let revisions = request
        .as_ref()
        .and_then(|body| body["files"].as_array())
        .map(|files| {
            files
                .iter()
                .map(|file| file["if_revision"].as_str().unwrap_or_default().to_string())
                .collect::<Vec<_>>()
        });
    if revisions != Some(vec!["rn-1".to_string(), "rs-1".to_string()])
        || note_change_wrote(&mut bound, change[0], &[(notes, "rn-2")]).is_ok()
        || bound
            .events
            .iter()
            .filter(|node| matches!(node.source, NodeSource::Observation(_)))
            .count()
            != 2
        // Three refusal records: the edit outside the read window, the
        // stale revision, and the partial written list.
        || bound
            .events
            .iter()
            .filter(|node| {
                matches!(node.source, NodeSource::Refused { .. })
            })
            .count()
            != 3
    {
        return Err(Broken(
            "a change was sent without its revisions or written in part".to_string(),
        ));
    }
    let mut noop = empty_journal();
    if !observe_read(&mut noop, notes, 1, "rn-1", None, false, "alpha\n")
        || (0..NOOP_EDIT_LIMIT)
            .any(|_| propose_edit(&mut noop, notes, "alpha", "alpha", Some(1)).is_err())
        || propose_edit(&mut noop, notes, "alpha", "alpha", Some(1)) != Err("repeated no-op edit")
        || propose_edit(
            &mut noop,
            "localhost://Users/self/Documents//notes.txt",
            "alpha",
            "x",
            Some(1),
        ) != Err("path not canonical")
        || observe_read(&mut noop, notes, 1, "rn-other", None, false, "alpha\n")
    {
        return Err(Broken(
            "a repeated no-op edit, a path alias or a second revision was accepted".to_string(),
        ));
    }
    let project = "localhost://Users/self/Projects/demo";
    let mut runs = empty_journal();
    let bytes_before =
        checkpoint(&runs).ok_or_else(|| Broken("the run checkpoint was missing".to_string()))?;
    if propose_run(&mut runs, "/tmp/demo", &[]).is_ok()
        || propose_run(&mut runs, project, &["/bin/sh".to_string()]).is_ok()
        || !runs.steps.is_empty()
    {
        return Err(Broken("a host path became a run".to_string()));
    }
    let run = propose_run(
        &mut runs,
        project,
        &["cargo".to_string(), "test".to_string()],
    )
    .map_err(|_| Broken("a project run was refused".to_string()))?;
    let held =
        checkpoint(&runs).ok_or_else(|| Broken("the run checkpoint was missing".to_string()))?;
    let recorded_argv = runs
        .steps
        .iter()
        .find(|step| step.id == run)
        .map(|step| step.argv.clone());
    if recorded_argv != Some(vec!["cargo".to_string(), "test".to_string()])
        || runs
            .steps
            .iter()
            .find(|step| step.id == run)
            .is_none_or(|step| step.kind != ProposalKind::Run || step.resource != project)
        || step_state(&runs, run) != Some(StepState::Prepared)
        || held != bytes_before
        || !cancel(&mut runs, run)
        || dispatch(&mut runs, run)
        || step_state(&runs, run) != Some(StepState::Cancelled)
        || checkpoint(&runs).as_ref() != Some(&held)
    {
        return Err(Broken("a cancelled run started".to_string()));
    }
    let mut restored = empty_journal();
    // Restore checks stay on the owner-area path. They are not the submitted plan.
    let file = "localhost://Users/self/Documents/note.txt";
    if propose_restore(&mut restored, file, 1).is_ok() || !restored.steps.is_empty() {
        return Err(Broken("an unknown restore created a step".to_string()));
    }
    if !observe(&mut restored, file, 1, "one") || !observe(&mut restored, file, 2, "two") {
        return Err(Broken("the restore target was not observed".to_string()));
    }
    let before_restore = restored.events.clone();
    if propose_restore(&mut restored, file, 9).is_ok()
        || propose_restore(&mut restored, file, 1).is_ok()
        || !restored.steps.is_empty()
        || restored.events != before_restore
    {
        return Err(Broken("a stale restore created a step".to_string()));
    }
    let restore = propose_restore(&mut restored, file, 2)
        .map_err(|_| Broken("a current restore was refused".to_string()))?;
    let replayed = replay(&model_bytes(&restored.events).unwrap_or_default())
        .ok_or_else(|| Broken("restore bytes did not replay".to_string()))?;
    if restored.events != before_restore
        || current_observed_text(&restored.events, file).as_deref() != Some("two")
        || restored
            .steps
            .iter()
            .find(|step| step.id == restore)
            .is_none_or(|step| {
                step.kind != ProposalKind::Restore || step.new != "two" || step.has_result
            })
        || read_observation(replayed.first().unwrap_or(&restored.events[0]))
            .is_none_or(|row| row.version != 1)
    {
        return Err(Broken("a restore applied the old text".to_string()));
    }
    let mut hosted = empty_journal();
    let model = "localhost://Models/hosted";
    let hosted_id = propose_hosted(&mut hosted, model)
        .map_err(|_| Broken("a hosted proposal was refused".to_string()))?;
    let hosted_events = hosted.events.clone();
    if hosted
        .steps
        .iter()
        .find(|step| step.id == hosted_id)
        .is_none_or(|step| step.kind != ProposalKind::Hosted || step.grant.is_some())
        || authorize(&mut hosted, hosted_id, None).is_ok()
        || !grant_refusal_is(&hosted.events, "no grant", model)
        || step_state(&hosted, hosted_id) != Some(StepState::Denied)
        || dispatch(&mut hosted, hosted_id)
        || events_under_grant_refusal(&hosted.events) != hosted_events.as_slice()
    {
        return Err(Broken(
            "a hosted proposal carried a secret or ran without a grant".to_string(),
        ));
    }
    let mut family = empty_journal();
    let parent = propose_run(
        &mut family,
        "localhost://Users/self/Projects/demo",
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("the parent run was refused".to_string()))?;
    if authorize(&mut family, parent, Some("fixture-grant")).is_err()
        || propose_child(&mut family, parent, "localhost://Users/self/Projects/other").is_ok()
        || family.steps.len() != 1
    {
        return Err(Broken("a child left the parent resource".to_string()));
    }
    let child = propose_child(
        &mut family,
        parent,
        "localhost://Users/self/Projects/demo/src",
    )
    .map_err(|_| Broken("a narrower child was refused".to_string()))?;
    let child_step = family
        .steps
        .iter()
        .find(|step| step.id == child)
        .ok_or_else(|| Broken("the child step was not recorded".to_string()))?;
    if child_step.kind != ProposalKind::Child
        || child_step.grant.is_some()
        || child_step.parent_id != Some(parent)
        || child_step.effect_id == parent
        || authorize_child(&mut family, child, Some("fixture-grant"))
        || family
            .steps
            .iter()
            .find(|step| step.id == child)
            .is_none_or(|step| step.grant.is_some() || step.state != StepState::Prepared)
        || !authorize_child(&mut family, child, Some("child-grant"))
        || family
            .steps
            .iter()
            .find(|step| step.id == child)
            .is_none_or(|step| step.grant.as_deref() != Some("child-grant"))
    {
        return Err(Broken("a child inherited the parent grant".to_string()));
    }
    let mut child_host =
        open_child_host(&family, parent, "localhost://Users/self/Projects/demo/src")
            .map_err(|_| Broken("a child host was refused".to_string()))?;
    let family_before = family.events.len();
    if open_child_host(&family, parent, "localhost://Users/self/Projects/other").is_ok()
        || child_host.events.len() != 1
        || child_host.events[0].text != SYSTEM_HEAD
        || child_host.steps.len() != 1
        || child_host.steps[0].grant.is_some()
        || grant_child_host(
            &mut child_host,
            Some("fixture-grant"),
            Some("fixture-grant"),
        )
        || child_host.steps[0].grant.is_some()
        || !grant_child_host(&mut child_host, Some("fixture-grant"), Some("child-grant"))
        || child_host.steps[0].grant.as_deref() != Some("child-grant")
        || record_child_result(&mut family, &child_host, "fixture-grant")
        || !record_child_result(&mut family, &child_host, "child result ok")
        || family.events.len() != family_before + 1
        || family
            .events
            .last()
            .is_none_or(|node| node.role != Role::ToolResult || node.text != "child result ok")
        || child_host.events.len() != 1
    {
        return Err(Broken("a child host shared the parent log".to_string()));
    }
    let mut project = empty_journal();
    if propose_init(&mut project, "/tmp", "demo").is_ok()
        || propose_init(&mut project, "self", "demo/app").is_ok()
        || !project.steps.is_empty()
    {
        return Err(Broken("a host path became a project".to_string()));
    }
    let init = propose_init(&mut project, "self", "demo")
        .map_err(|_| Broken("a project proposal was refused".to_string()))?;
    if project
        .steps
        .iter()
        .find(|step| step.id == init)
        .is_none_or(|step| {
            step.kind != ProposalKind::Init
                || step.resource != "localhost://Users/self/Projects/demo"
                || step.resource.starts_with('/')
        })
        || step_state(&project, init) != Some(StepState::Prepared)
    {
        return Err(Broken("a project proposal stored a host path".to_string()));
    }
    let file = format!("{}/index.html", "localhost://Users/self/Projects/demo");
    if propose_scaffold(&mut project, init, "index.html", "<h1>demo</h1>", Some(1)).is_ok()
        || observe(&mut project, "/tmp/secret", 1, "no")
        || !observe(&mut project, &file, 1, "")
        || propose_scaffold(
            &mut project,
            init,
            "../index.html",
            "<h1>demo</h1>",
            Some(1),
        )
        .is_ok()
        || propose_scaffold(&mut project, init, "index.html", "<h1>demo</h1>", Some(2)).is_ok()
    {
        return Err(Broken("a scaffold skipped the version rules".to_string()));
    }
    let before_scaffold = project.events.clone();
    let scaffold = propose_scaffold(&mut project, init, "index.html", "<h1>demo</h1>", Some(1))
        .map_err(|_| Broken("an empty scaffold was refused".to_string()))?;
    let entry = project_tree_hash(&[("index.html", "<h1>demo</h1>"), ("style.css", "body{}")])
        .ok_or_else(|| Broken("the project tree hash was missing".to_string()))?;
    let changed = project_tree_hash(&[("index.html", "<h1>demo</h1>"), ("style.css", "h1{}")])
        .ok_or_else(|| Broken("the project tree hash was missing".to_string()))?;
    if project.events != before_scaffold
        || current_observed_text(&project.events, &file).as_deref() != Some("")
        || project
            .steps
            .iter()
            .find(|step| step.id == scaffold)
            .is_none_or(|step| step.new != "<h1>demo</h1>" || step.has_result)
        || entry == changed
        || project_tree_hash(&[("/tmp/style.css", "body{}")]).is_some()
    {
        return Err(Broken("a scaffold write applied the file".to_string()));
    }
    let run = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["true".to_string()],
    )
    .map_err(|_| Broken("the run seat was refused".to_string()))?;
    if project
        .steps
        .iter()
        .find(|step| step.id == run)
        .is_none_or(|step| step.seat != "microvm")
    {
        return Err(Broken("a run used a seat other than microvm".to_string()));
    }
    let events_before_result = project.events.clone();
    if record_run_result(&mut project, run, 0, "ok", "")
        || authorize(&mut project, run, Some("fixture-grant")).is_err()
        || record_run_result(&mut project, run, 0, "ok", "")
        || !dispatch(&mut project, run)
        || record_run_result(&mut project, run, 0, "ok", "/tmp/out")
        || record_run_result(&mut project, run, 0, &"x".repeat(RUN_LOG_BUDGET + 1), "")
        || !record_run_result(&mut project, run, 0, "init: hello from vm smoke test", "")
        || record_run_result(&mut project, run, 0, "again", "")
        || project.events.last().is_none_or(|node| {
            node.role != Role::ToolResult || node.text != "exit 0\ninit: hello from vm smoke test\n"
        })
        || project.events.len() != events_before_result.len() + 1
    {
        return Err(Broken(
            "a run result was recorded without a granted dispatch".to_string(),
        ));
    }
    let failed = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["false".to_string()],
    )
    .map_err(|_| Broken("a failed command was refused".to_string()))?;
    if authorize(&mut project, failed, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, failed)
        || !record_run_result(&mut project, failed, 1, "init: command failed", "")
        || project.events.len() != events_before_result.len() + 2
        || project
            .events
            .iter()
            .rev()
            .nth(1)
            .is_none_or(|node| node.text != "exit 0\ninit: hello from vm smoke test\n")
        || project.events.last().is_none_or(|node| {
            node.role != Role::ToolResult || node.text != "exit 1\ninit: command failed\n"
        })
    {
        return Err(Broken(
            "a failed command was recorded as success".to_string(),
        ));
    }
    let tested = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("a rust test result was refused".to_string()))?;
    let broken = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("a rust test result was refused".to_string()))?;
    if observe(
        &mut project,
        "localhost://Users/self/Projects/demo/index.html",
        1,
        "<h1>demo</h1>",
    ) || !observe(
        &mut project,
        "localhost://Users/self/Projects/demo/index.html",
        2,
        "<h1>demo</h1>",
    ) || !observe(
        &mut project,
        "localhost://Users/self/Projects/demo/style.css",
        1,
        "body{}",
    ) || !observe(
        &mut project,
        "localhost://Users/self/Projects/demo/notes.txt",
        1,
        "hello from the project",
    ) || authorize(&mut project, tested, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, tested)
        || !record_run_result(
            &mut project,
            tested,
            0,
            "project demo a1097f0d6ed225ad16b19f19d6a260816af54c74bfe82b11e4ce2020233497f1\ntest result: ok",
            "",
        )
        || authorize(&mut project, broken, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, broken)
        || !record_run_result(&mut project, broken, 101, "test result: FAILED", "")
        || project.events.iter().rev().nth(1).is_none_or(|node| {
                node.text != "exit 0\nproject demo a1097f0d6ed225ad16b19f19d6a260816af54c74bfe82b11e4ce2020233497f1\ntest result: ok\n"
        })
        || project.events.last().is_none_or(|node| {
            node.role != Role::ToolResult || node.text != "exit 101\ntest result: FAILED\n"
        })
    {
        return Err(Broken(
            "a rust test result was recorded as the wrong exit".to_string(),
        ));
    }
    let mismatch = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("a mismatched exit was refused".to_string()))?;
    let before_mismatch = project.events.len();
    if authorize(&mut project, mismatch, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, mismatch)
        || record_run_result(&mut project, mismatch, 0, "test result: FAILED", "")
        || project.events.len() != before_mismatch
    {
        return Err(Broken("a mismatched exit was recorded".to_string()));
    }
    let mut edited = empty_journal();
    let style = "localhost://Users/self/Projects/demo/style.css";
    let page = "localhost://Users/self/Projects/demo/index.html";
    if !observe(&mut edited, page, 1, "<h1>demo</h1>") || !observe(&mut edited, style, 1, "body{}")
    {
        return Err(Broken("the project was not read".to_string()));
    }
    let edit = propose_edit(&mut edited, style, "body{}", "h1{}", Some(1))
        .map_err(|_| Broken("the stylesheet edit was refused".to_string()))?;
    if note_provider_wrote(&mut edited, edit)
        || authorize(&mut edited, edit, Some("fixture-grant")).is_err()
        || !dispatch(&mut edited, edit)
        || !note_provider_wrote(&mut edited, edit)
        || note_crash(&mut edited, edit)
        || current_observed_text(&edited.events, style).as_deref() != Some("h1{}")
    {
        return Err(Broken(
            "a granted edit did not become the current text".to_string(),
        ));
    }
    let bytes = model_bytes(&edited.events)
        .ok_or_else(|| Broken("the edit log could not be saved".to_string()))?;
    let restored =
        replay(&bytes).ok_or_else(|| Broken("the edit log could not be resumed".to_string()))?;
    if current_observed_text(&restored, style).as_deref() != Some("h1{}") {
        return Err(Broken("the edit did not survive resume".to_string()));
    }
    let mut crashed = empty_journal();
    let notes = "localhost://Users/self/Projects/demo/notes.txt";
    if !observe(&mut crashed, notes, 1, "hello from the project") {
        return Err(Broken("the note was not read".to_string()));
    }
    let pending = propose_edit(
        &mut crashed,
        notes,
        "hello from the project",
        "hello again",
        Some(1),
    )
    .map_err(|_| Broken("the note edit was refused".to_string()))?;
    if authorize(&mut crashed, pending, Some("fixture-grant")).is_err()
        || !dispatch(&mut crashed, pending)
        || !note_crash(&mut crashed, pending)
        || note_provider_wrote(&mut crashed, pending)
        || current_observed_text(&crashed.events, notes).as_deref()
            != Some("hello from the project")
    {
        return Err(Broken("a crash applied the note".to_string()));
    }
    let mut stopped = empty_journal();
    if !observe(
        &mut stopped,
        "localhost://Users/self/Projects/demo/notes.txt",
        1,
        "hello from the project",
    ) {
        return Err(Broken("the note was not read".to_string()));
    }
    let held = propose_edit(
        &mut stopped,
        "localhost://Users/self/Projects/demo/notes.txt",
        "hello from the project",
        "hello again",
        Some(1),
    )
    .map_err(|_| Broken("the note edit was refused".to_string()))?;
    if !cancel(&mut stopped, held)
        || note_provider_wrote(&mut stopped, held)
        || dispatch(&mut stopped, held)
        || current_observed_text(&stopped.events, notes).as_deref()
            != Some("hello from the project")
    {
        return Err(Broken("a cancel applied the note".to_string()));
    }
    let listed = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["files".to_string()],
    )
    .map_err(|_| Broken("the file list was refused".to_string()))?;
    let doubled = "project file index.html\nproject file index.html\nproject file notes.txt\nproject file notes.txt\nproject file style.css\nproject file style.css";
    if authorize(&mut project, listed, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, listed)
        || record_run_result(
            &mut project,
            listed,
            0,
            "project file index.html\nproject file style.css",
            "",
        )
        || record_run_result(
            &mut project,
            listed,
            0,
            &format!(
                "{doubled}\nproject demo a1097f0d6ed225ad16b19f19d6a260816af54c74bfe82b11e4ce2020233497f1\ntest result: ok"
            ),
            "",
        )
        || !record_run_result(&mut project, listed, 0, doubled, "")
    {
        return Err(Broken(
            "a doubled file list was refused".to_string(),
        ));
    }
    let noted = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("the note read was refused".to_string()))?;
    let listed_effect = project
        .steps
        .iter()
        .find(|step| step.id == listed)
        .map(|step| step.effect_id);
    let noted_effect = project
        .steps
        .iter()
        .find(|step| step.id == noted)
        .map(|step| step.effect_id);
    if listed_effect.is_none()
        || listed_effect == noted_effect
        || authorize(&mut project, noted, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, noted)
        || record_run_result(&mut project, noted, 0, doubled, "")
        || !record_run_result(
            &mut project,
            noted,
            0,
            "project note hello from the project",
            "",
        )
    {
        return Err(Broken("a file list was stored as the note".to_string()));
    }
    let blocked = propose_edit(
        &mut project,
        "localhost://Users/self/Projects/demo/notes.txt",
        "hello from the project",
        "hello again",
        Some(1),
    )
    .map_err(|_| Broken("the note rewrite was refused".to_string()))?;
    if authorize(&mut project, blocked, Some("fixture-grant")).is_err()
        || dispatch(&mut project, blocked)
        || note_provider_wrote(&mut project, blocked)
        || current_observed_text(
            &project.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello from the project")
    {
        return Err(Broken("a note rewrite passed an open scaffold".to_string()));
    }
    let reread = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("the rewritten note was refused".to_string()))?;
    if !cancel(&mut project, scaffold)
        || current_observed_text(
            &project.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello from the project")
        || !dispatch(&mut project, blocked)
        || !note_provider_wrote(&mut project, blocked)
        || authorize(&mut project, reread, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, reread)
        || record_run_result(
            &mut project,
            reread,
            0,
            "project note hello from the project",
            "",
        )
        || !record_run_result(&mut project, reread, 0, "project note hello again", "")
    {
        return Err(Broken(
            "a cancelled scaffold still blocked the note".to_string(),
        ));
    }
    let earlier = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("the earlier note was refused".to_string()))?;
    let pending = propose_edit(
        &mut project,
        "localhost://Users/self/Projects/demo/notes.txt",
        "hello again",
        "hello once more",
        Some(2),
    )
    .map_err(|_| Broken("the rewritten edit was refused".to_string()))?;
    if observe(
        &mut project,
        "localhost://Users/self/Projects/demo/notes.txt",
        1,
        "hello again",
    ) || !observe(
        &mut project,
        "localhost://Users/self/Projects/demo/notes.txt",
        1,
        "hello from the project",
    ) || authorize(&mut project, pending, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, pending)
        || note_provider_wrote(&mut project, pending)
        || step_state(&project, pending) != Some(StepState::Denied)
        || current_observed_text(
            &project.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello from the project")
        || authorize(&mut project, earlier, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, earlier)
        || record_run_result(&mut project, earlier, 0, "project note hello again", "")
        || !record_run_result(
            &mut project,
            earlier,
            0,
            "project note hello from the project",
            "",
        )
    {
        return Err(Broken(
            "the rewritten note stayed current after the older read".to_string(),
        ));
    }
    let fresh = propose_edit(
        &mut project,
        "localhost://Users/self/Projects/demo/notes.txt",
        "hello from the project",
        "hello again",
        Some(1),
    )
    .map_err(|_| Broken("the current note edit was refused".to_string()))?;
    let quoted = propose_run(
        &mut project,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("the current note edit was refused".to_string()))?;
    if authorize(&mut project, fresh, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, fresh)
        || !note_provider_wrote(&mut project, fresh)
        || current_observed_text(
            &project.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello again")
        || authorize(&mut project, quoted, Some("fixture-grant")).is_err()
        || !dispatch(&mut project, quoted)
        || record_run_result(
            &mut project,
            quoted,
            0,
            "project note hello from the project",
            "",
        )
        || !record_run_result(&mut project, quoted, 0, "project note hello again", "")
    {
        return Err(Broken("the current note edit was refused".to_string()));
    }
    let saved = model_bytes(&project.events)
        .ok_or_else(|| Broken("resume lost the current note".to_string()))?;
    let Some(resumed) = replay(&saved) else {
        return Err(Broken("resume lost the current note".to_string()));
    };
    if current_observed_text(&resumed, "localhost://Users/self/Projects/demo/notes.txt").as_deref()
        != Some("hello again")
    {
        return Err(Broken("resume lost the current note".to_string()));
    }
    let mut page = empty_journal();
    let page_init = propose_init(&mut page, "self", "demo")
        .map_err(|_| Broken("the empty page was refused".to_string()))?;
    let page_file = "localhost://Users/self/Projects/demo/index.html";
    if !observe(&mut page, page_file, 1, "") {
        return Err(Broken("the empty page was refused".to_string()));
    }
    let filling = propose_scaffold(&mut page, page_init, "index.html", "<h1>demo</h1>", Some(1))
        .map_err(|_| Broken("the empty page was refused".to_string()))?;
    if let Some(step) = page.steps.iter_mut().find(|step| step.id == filling) {
        step.seen_version = Some(1);
    }
    if !observe(
        &mut page,
        "localhost://Users/self/Projects/demo/notes.txt",
        1,
        "hello from the project",
    ) {
        return Err(Broken("the empty page was refused".to_string()));
    }
    let follow = propose_edit(
        &mut page,
        "localhost://Users/self/Projects/demo/notes.txt",
        "hello from the project",
        "hello again",
        Some(1),
    )
    .map_err(|_| Broken("a refused scaffold blocked the note".to_string()))?;
    if authorize(&mut page, filling, Some("fixture-grant")).is_err()
        || !dispatch(&mut page, filling)
        || note_provider_wrote(&mut page, filling)
        || step_state(&page, filling) != Some(StepState::Denied)
        || current_observed_text(&page.events, page_file).as_deref() != Some("")
        || authorize(&mut page, follow, Some("fixture-grant")).is_err()
        || !dispatch(&mut page, follow)
        || !note_provider_wrote(&mut page, follow)
        || current_observed_text(
            &page.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello again")
    {
        return Err(Broken("a refused scaffold blocked the note".to_string()));
    }
    let mut folded = two_turns();
    if !observe(
        &mut folded,
        "localhost://Users/self/Projects/demo/notes.txt",
        1,
        "hello again",
    ) || !compact(&mut folded, COMPACTION_SUMMARY)
        || current_observed_text(
            &folded.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello again")
    {
        return Err(Broken("a shorter log dropped the current note".to_string()));
    }
    let quoted = propose_run(
        &mut folded,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("a shorter log refused the current note".to_string()))?;
    let follow = propose_edit(
        &mut folded,
        "localhost://Users/self/Projects/demo/notes.txt",
        "hello again",
        "hello once more",
        Some(1),
    )
    .map_err(|_| Broken("a shorter log refused the current note".to_string()))?;
    if authorize(&mut folded, quoted, Some("fixture-grant")).is_err()
        || !dispatch(&mut folded, quoted)
        || record_run_result(
            &mut folded,
            quoted,
            0,
            "project note hello from the project",
            "",
        )
        || !record_run_result(&mut folded, quoted, 0, "project note hello again", "")
        || authorize(&mut folded, follow, Some("fixture-grant")).is_err()
        || !dispatch(&mut folded, follow)
        || !note_provider_wrote(&mut folded, follow)
        || current_observed_text(
            &folded.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello once more")
    {
        return Err(Broken("a shorter log refused the current note".to_string()));
    }
    let mut crashed = folded.clone();
    if !begin_compact(&mut crashed, COMPACTION_SUMMARY)
        || !note_crash_during_compact(&mut crashed)
        || crashed.compaction_open
        || commit_compact(&mut crashed)
        || current_observed_text(
            &crashed.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello once more")
        || observed_text_at(
            &crashed.events,
            "localhost://Users/self/Projects/demo/notes.txt",
            1,
        )
        .as_deref()
            != Some("hello again")
    {
        return Err(Broken(
            "a crash during shortening dropped the note".to_string(),
        ));
    }
    if !compact(&mut folded, COMPACTION_SUMMARY)
        || current_observed_text(
            &folded.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello once more")
        || observe(
            &mut folded,
            "localhost://Users/self/Projects/demo/notes.txt",
            1,
            "hello once more",
        )
        || !observe(
            &mut folded,
            "localhost://Users/self/Projects/demo/notes.txt",
            1,
            "hello again",
        )
        || current_observed_text(
            &folded.events,
            "localhost://Users/self/Projects/demo/notes.txt",
        )
        .as_deref()
            != Some("hello again")
    {
        return Err(Broken(
            "a second shorter log dropped the older note".to_string(),
        ));
    }
    let mut tree = two_turns();
    if admit_skill(&mut tree, "Prefer the Runtime grant.").is_err()
        || !observe(
            &mut tree,
            "localhost://Users/self/Projects/demo/index.html",
            1,
            "<h1>demo</h1>",
        )
        || !observe(
            &mut tree,
            "localhost://Users/self/Projects/demo/style.css",
            1,
            "body{}",
        )
        || !observe(
            &mut tree,
            "localhost://Users/self/Projects/demo/notes.txt",
            1,
            "hello from the project",
        )
        || !compact(&mut tree, COMPACTION_SUMMARY)
    {
        return Err(Broken("a shorter log dropped the project".to_string()));
    }
    let listed = propose_run(
        &mut tree,
        "localhost://Users/self/Projects/demo",
        &["files".to_string()],
    )
    .map_err(|_| Broken("a shorter log dropped the project".to_string()))?;
    let checked = propose_run(
        &mut tree,
        "localhost://Users/self/Projects/demo",
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("a shorter log dropped the project".to_string()))?;
    if !tree.events.iter().any(|node| {
        node.source == NodeSource::Skill && node.text == "Prefer the Runtime grant."
    }) || authorize(&mut tree, listed, Some("fixture-grant")).is_err()
        || !dispatch(&mut tree, listed)
        || record_run_result(
            &mut tree,
            listed,
            0,
            "project file index.html\nproject file style.css",
            "",
        )
        || !record_run_result(
            &mut tree,
            listed,
            0,
            "project file index.html\nproject file notes.txt\nproject file style.css",
            "",
        )
        || authorize(&mut tree, checked, Some("fixture-grant")).is_err()
        || !dispatch(&mut tree, checked)
        || !record_run_result(
            &mut tree,
            checked,
            0,
            "project demo a1097f0d6ed225ad16b19f19d6a260816af54c74bfe82b11e4ce2020233497f1\ntest result: ok",
            "",
        )
    {
        return Err(Broken(
            "a shorter log dropped the project".to_string(),
        ));
    }
    let mut workspace = two_turns();
    if !admit_snapshot(
        &mut workspace,
        "localhost://Users/self",
        "2026-10-13T01:29:00Z",
        "localhost://Users/self/Projects/demo/notes.txt",
    ) || !compact(&mut workspace, COMPACTION_SUMMARY)
        || !workspace.events.iter().any(|node| {
            node.source == NodeSource::Snapshot && node.text == "localhost://Users/self"
        })
        || !workspace
            .events
            .iter()
            .any(|node| node.source == NodeSource::Snapshot && node.text == "2026-10-13T01:29:00Z")
        || !workspace.events.iter().any(|node| {
            node.source == NodeSource::Snapshot
                && node.text == "localhost://Users/self/Projects/demo/notes.txt"
        })
    {
        return Err(Broken("a shorter log dropped the workspace".to_string()));
    }
    let mut goal = two_turns();
    let goal_steps = goal.steps.len();
    if record_visible(&mut goal, VisibleRecord::Goal, "")
        || record_visible(&mut goal, VisibleRecord::Goal, "/tmp")
        || !record_visible(&mut goal, VisibleRecord::Goal, "finish the note")
        || !record_visible(&mut goal, VisibleRecord::Todo, "keep the note current")
        || !record_visible(&mut goal, VisibleRecord::PlanEntered, "edit the note")
        || !record_visible(&mut goal, VisibleRecord::PlanExitAsked, "the note is ready")
        || goal.epoch != 1
        || goal.steps.len() != goal_steps
        || !compact(&mut goal, COMPACTION_SUMMARY)
        || goal.events.iter().any(|node| node.text == "second turn")
        || !goal
            .events
            .iter()
            .any(|node| node.source == NodeSource::Goal && node.text == "finish the note")
        || !goal.events.iter().any(|node| {
            node.source == NodeSource::PlanExitAsked && node.text == "the note is ready"
        })
    {
        return Err(Broken("a shorter log dropped the goal".to_string()));
    }
    let mut inbox = two_turns();
    let denied = propose_step(&mut inbox);
    let missing = propose_step(&mut inbox);
    let session = propose_step(&mut inbox);
    let standing = propose_step(&mut inbox);
    if apply_inbox(&mut inbox, denied, InboxAnswer::Deny, Some("fixture-grant"))
        || step_state(&inbox, denied) != Some(StepState::Denied)
        || inbox
            .steps
            .iter()
            .find(|step| step.id == denied)
            .is_none_or(|step| step.grant.is_some() || step.inbox != "deny")
        || apply_inbox(&mut inbox, missing, InboxAnswer::AllowOnce, None)
        || step_state(&inbox, missing) != Some(StepState::Denied)
        || apply_inbox(&mut inbox, session, InboxAnswer::AllowSession, Some(""))
        || step_state(&inbox, session) != Some(StepState::Denied)
        || !apply_inbox(
            &mut inbox,
            standing,
            InboxAnswer::Standing,
            Some("fixture-grant"),
        )
        || step_state(&inbox, standing) != Some(StepState::Prepared)
        || inbox
            .steps
            .iter()
            .find(|step| step.id == standing)
            .is_none_or(|step| {
                step.grant.as_deref() != Some("fixture-grant") || step.inbox != "standing"
            })
        || model_bytes(&inbox.events).is_none_or(|bytes| {
            !bytes
                .windows(b"inbox: standing".len())
                .any(|window| window == b"inbox: standing")
                || bytes
                    .windows(b"fixture-grant".len())
                    .any(|window| window == b"fixture-grant")
        })
        || !compact(&mut inbox, COMPACTION_SUMMARY)
        || !inbox
            .events
            .iter()
            .any(|node| node.source == NodeSource::Inbox(InboxAnswer::Standing))
        || model_bytes(&inbox.events).is_none_or(|bytes| {
            bytes
                .windows(b"fixture-grant".len())
                .any(|window| window == b"fixture-grant")
        })
        || apply_inbox(&mut inbox, standing, InboxAnswer::Deny, Some("other-grant"))
        || inbox
            .steps
            .iter()
            .find(|step| step.id == standing)
            .is_none_or(|step| {
                step.grant.as_deref() != Some("fixture-grant") || step.inbox != "standing"
            })
    {
        return Err(Broken("an inbox answer minted a grant".to_string()));
    }
    let held = propose_step(&mut inbox);
    let other = propose_step(&mut inbox);
    if !apply_inbox(
        &mut inbox,
        held,
        InboxAnswer::Standing,
        Some("fixture-grant"),
    ) || !cancel(&mut inbox, held)
        || dispatch(&mut inbox, held)
        || step_state(&inbox, held) != Some(StepState::Cancelled)
        || !inbox
            .events
            .iter()
            .any(|node| node.source == NodeSource::Inbox(InboxAnswer::Standing))
        || step_state(&inbox, other) != Some(StepState::Prepared)
        || inbox
            .steps
            .iter()
            .find(|step| step.id == other)
            .is_none_or(|step| step.grant.is_some() || !step.inbox.is_empty())
        || !dispatch(&mut inbox, standing)
    {
        return Err(Broken("an inbox answer minted a grant".to_string()));
    }
    if let Some(step) = inbox.steps.iter_mut().find(|step| step.id == standing) {
        step.resource = "localhost://Users/self/Projects/demo".to_string();
    }
    let notes = "localhost://Users/self/Projects/demo/notes.txt";
    if !observe(&mut inbox, notes, 1, "hello from the project")
        || spill_pointer(&mut inbox, standing, "/tmp/secret")
        || spill_pointer(
            &mut inbox,
            standing,
            "localhost://Users/self/Projects/demo/style.css",
        )
        || spill_pointer(&mut inbox, other, notes)
        || !spill_pointer(&mut inbox, standing, notes)
        || current_observed_text(&inbox.events, notes).as_deref() != Some("hello from the project")
        || spill_pointer(&mut inbox, standing, notes)
        || !inbox
            .events
            .iter()
            .any(|node| node.role == Role::ToolResult && node.text == format!("spill\n{notes}\n1"))
        || !compact(&mut inbox, COMPACTION_SUMMARY)
        || current_observed_text(&inbox.events, notes).as_deref() != Some("hello from the project")
        || !inbox.events.iter().any(|node| {
            node.source
                == NodeSource::Spill {
                    resource: notes.to_string(),
                    version: 1,
                }
        })
        || model_bytes(&inbox.events).is_none_or(|bytes| {
            bytes
                .windows(b"fixture-grant".len())
                .any(|window| window == b"fixture-grant")
        })
    {
        return Err(Broken("a spill pointer replaced the file".to_string()));
    }
    let moved = propose_edit(
        &mut inbox,
        notes,
        "hello from the project",
        "hello again",
        Some(1),
    )
    .map_err(|_| Broken("a later edit moved the spill pointer".to_string()))?;
    if authorize(&mut inbox, moved, Some("fixture-grant")).is_err()
        || !dispatch(&mut inbox, moved)
        || !note_provider_wrote(&mut inbox, moved)
        || current_observed_text(&inbox.events, notes).as_deref() != Some("hello again")
        || observed_text_at(&inbox.events, notes, 1).as_deref() != Some("hello from the project")
        || text_at_spill(&inbox.events, notes).as_deref() != Some("hello from the project")
        || !inbox.events.iter().any(|node| {
            node.source
                == NodeSource::Spill {
                    resource: notes.to_string(),
                    version: 1,
                }
        })
    {
        return Err(Broken("a later edit moved the spill pointer".to_string()));
    }
    let again = propose_run(
        &mut inbox,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("the newer spill pointer was ignored".to_string()))?;
    if authorize(&mut inbox, again, Some("fixture-grant")).is_err()
        || !dispatch(&mut inbox, again)
        || !spill_pointer(&mut inbox, again, notes)
        || text_at_spill(&inbox.events, notes).as_deref() != Some("hello again")
        || observed_text_at(&inbox.events, notes, 1).as_deref() != Some("hello from the project")
        || !inbox.events.iter().any(|node| {
            node.source
                == NodeSource::Spill {
                    resource: notes.to_string(),
                    version: 1,
                }
        })
        || !inbox.events.iter().any(|node| {
            node.source
                == NodeSource::Spill {
                    resource: notes.to_string(),
                    version: 2,
                }
        })
    {
        return Err(Broken("the newer spill pointer was ignored".to_string()));
    }
    let style = "localhost://Users/self/Projects/demo/style.css";
    let styled = propose_run(
        &mut inbox,
        "localhost://Users/self/Projects/demo",
        &["files".to_string()],
    )
    .map_err(|_| Broken("a spill pointer crossed files".to_string()))?;
    if !observe(&mut inbox, style, 1, "body{}")
        || spill_pointer(&mut inbox, again, style)
        || authorize(&mut inbox, styled, Some("fixture-grant")).is_err()
        || !dispatch(&mut inbox, styled)
        || !spill_pointer(&mut inbox, styled, style)
        || text_at_spill(&inbox.events, notes).as_deref() != Some("hello again")
        || text_at_spill(&inbox.events, style).as_deref() != Some("body{}")
    {
        return Err(Broken("a spill pointer crossed files".to_string()));
    }
    inbox.events.push(SurfaceNode {
        role: Role::User,
        text: String::new(),
        source: NodeSource::Spill {
            resource: notes.to_string(),
            version: 9,
        },
    });
    if text_at_spill(&inbox.events, notes).as_deref() != Some("hello again") {
        return Err(Broken(
            "a missing spill version hid the earlier pointer".to_string(),
        ));
    }
    let mut family = two_turns();
    let parent = propose_run(
        &mut family,
        "localhost://Users/self/Projects/demo",
        &["note".to_string()],
    )
    .map_err(|_| Broken("a child took the parent grant".to_string()))?;
    let child = propose_child(
        &mut family,
        parent,
        "localhost://Users/self/Projects/demo/src",
    )
    .map_err(|_| Broken("a child took the parent grant".to_string()))?;
    let standing_lines = |events: &[SurfaceNode]| {
        events
            .iter()
            .filter(|node| node.source == NodeSource::Inbox(InboxAnswer::Standing))
            .count()
    };
    if !apply_inbox(
        &mut family,
        parent,
        InboxAnswer::Standing,
        Some("fixture-grant"),
    ) || standing_lines(&family.events) != 1
        || apply_inbox(
            &mut family,
            child,
            InboxAnswer::Standing,
            Some("fixture-grant"),
        )
        || standing_lines(&family.events) != 1
        || family
            .steps
            .iter()
            .find(|step| step.id == child)
            .is_none_or(|step| step.grant.is_some() || !step.inbox.is_empty())
        || !apply_inbox(
            &mut family,
            child,
            InboxAnswer::Standing,
            Some("child-grant"),
        )
        || standing_lines(&family.events) != 2
        || family
            .steps
            .iter()
            .find(|step| step.id == child)
            .is_none_or(|step| {
                step.grant.as_deref() != Some("child-grant") || step.inbox != "standing"
            })
        || !dispatch(&mut family, child)
        || step_state(&family, parent) != Some(StepState::Prepared)
        || family
            .steps
            .iter()
            .find(|step| step.id == parent)
            .is_none_or(|step| step.grant.as_deref() != Some("fixture-grant"))
        || model_bytes(&family.events).is_none_or(|bytes| {
            bytes
                .windows(b"fixture-grant".len())
                .any(|window| window == b"fixture-grant")
                || bytes
                    .windows(b"child-grant".len())
                    .any(|window| window == b"child-grant")
        })
    {
        return Err(Broken("a child took the parent grant".to_string()));
    }
    let held = propose_child(
        &mut family,
        parent,
        "localhost://Users/self/Projects/demo/lib",
    )
    .map_err(|_| Broken("cancelling the child cancelled the parent".to_string()))?;
    if !apply_inbox(
        &mut family,
        held,
        InboxAnswer::Standing,
        Some("child-grant"),
    ) || standing_lines(&family.events) != 3
        || !cancel(&mut family, held)
        || dispatch(&mut family, held)
        || step_state(&family, held) != Some(StepState::Cancelled)
        || step_state(&family, parent) != Some(StepState::Prepared)
        || step_state(&family, child) != Some(StepState::Dispatched)
        || standing_lines(&family.events) != 3
    {
        return Err(Broken(
            "cancelling the child cancelled the parent".to_string(),
        ));
    }
    let sent = propose_child(
        &mut family,
        parent,
        "localhost://Users/self/Projects/demo/tests",
    )
    .map_err(|_| Broken("a crash of the child moved the parent".to_string()))?;
    if !apply_inbox(
        &mut family,
        sent,
        InboxAnswer::Standing,
        Some("child-grant"),
    ) || !dispatch(&mut family, sent)
        || !note_crash(&mut family, sent)
        || step_state(&family, sent) != Some(StepState::SettlementUnknown)
        || dispatch(&mut family, sent)
        || step_state(&family, parent) != Some(StepState::Prepared)
        || step_state(&family, child) != Some(StepState::Dispatched)
        || standing_lines(&family.events) != 4
    {
        return Err(Broken("a crash of the child moved the parent".to_string()));
    }
    let main = "localhost://Users/self/Projects/demo/src/main.rs";
    if !observe(&mut family, main, 1, "fn main() {}")
        || !spill_pointer(&mut family, child, main)
        || note_crash(&mut family, child)
        || step_state(&family, child) != Some(StepState::Dispatched)
        || text_at_spill(&family.events, main).as_deref() != Some("fn main() {}")
        || step_state(&family, parent) != Some(StepState::Prepared)
    {
        return Err(Broken("a crash erased the child's result".to_string()));
    }
    let saved = model_bytes(&family.events)
        .ok_or_else(|| Broken("resume lost the child's file".to_string()))?;
    let Some(resumed) = replay(&saved) else {
        return Err(Broken("resume lost the child's file".to_string()));
    };
    if text_at_spill(&resumed, main).as_deref() != Some("fn main() {}")
        || !compact(&mut family, COMPACTION_SUMMARY)
        || text_at_spill(&family.events, main).as_deref() != Some("fn main() {}")
    {
        return Err(Broken("resume lost the child's file".to_string()));
    }
    let mut repeats = empty_journal();
    let project = "localhost://Users/self/Projects/demo";
    let first = propose_run(&mut repeats, project, &["note".to_string()])
        .map_err(|_| Broken("the same command ran twice".to_string()))?;
    let second = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("the same command ran twice".to_string()))?;
    let third = propose_run(&mut repeats, project, &["note".to_string()])
        .map_err(|_| Broken("the same command ran twice".to_string()))?;
    let other = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &["note".to_string()],
    )
    .map_err(|_| Broken("the same command ran twice".to_string()))?;
    if authorize(&mut repeats, first, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, second, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, third, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, other, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, first)
        || dispatch(&mut repeats, third)
        || !dispatch(&mut repeats, other)
        || step_state(&repeats, third) != Some(StepState::Prepared)
        || !dispatch(&mut repeats, second)
        || !record_run_result(&mut repeats, first, 0, "ok", "")
        || !dispatch(&mut repeats, third)
    {
        return Err(Broken("the same command ran twice".to_string()));
    }
    let ready = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("different tests were treated as one command".to_string()))?;
    let missing = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::a_missing_piece_fails".to_string(),
        ],
    )
    .map_err(|_| Broken("different tests were treated as one command".to_string()))?;
    let ready_again = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("different tests were treated as one command".to_string()))?;
    if authorize(&mut repeats, ready, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, missing, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, ready_again, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, ready)
        || !dispatch(&mut repeats, missing)
        || dispatch(&mut repeats, ready_again)
        || step_state(&repeats, ready_again) != Some(StepState::Prepared)
    {
        return Err(Broken(
            "different tests were treated as one command".to_string(),
        ));
    }
    let missing_again = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::a_missing_piece_fails".to_string(),
        ],
    )
    .map_err(|_| Broken("the other test closed with it".to_string()))?;
    if !record_run_result(&mut repeats, ready, 0, "test result: ok", "")
        || !dispatch(&mut repeats, ready_again)
        || !repeats.steps.iter().any(|step| {
            step.id == missing && step.state == StepState::Dispatched && !step.has_result
        })
        || authorize(&mut repeats, missing_again, Some("fixture-grant")).is_err()
        || dispatch(&mut repeats, missing_again)
        || step_state(&repeats, missing_again) != Some(StepState::Prepared)
    {
        return Err(Broken("the other test closed with it".to_string()));
    }
    if !note_crash(&mut repeats, missing)
        || record_run_result(&mut repeats, missing, 101, "test result: FAILED", "")
        || dispatch(&mut repeats, missing_again)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_again) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_again && step.state == StepState::Dispatched && !step.has_result
        })
        || note_crash(&mut repeats, ready)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready && step.has_result)
    {
        return Err(Broken("a crash of one test held the other".to_string()));
    }
    let ready_third = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("finishing one test freed the crashed name".to_string()))?;
    if !record_run_result(&mut repeats, ready_again, 0, "test result: ok", "")
        || authorize(&mut repeats, ready_third, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, ready_third)
        || dispatch(&mut repeats, missing_again)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_again) != Some(StepState::Prepared)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready && step.has_result)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_again && step.has_result)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == missing && !step.has_result)
    {
        return Err(Broken(
            "finishing one test freed the crashed name".to_string(),
        ));
    }
    let missing_third = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::a_missing_piece_fails".to_string(),
        ],
    )
    .map_err(|_| Broken("cancelling the waiting copy freed the crash".to_string()))?;
    if cancel(&mut repeats, missing)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || !cancel(&mut repeats, missing_again)
        || dispatch(&mut repeats, missing_again)
        || step_state(&repeats, missing_again) != Some(StepState::Cancelled)
        || authorize(&mut repeats, missing_third, Some("fixture-grant")).is_err()
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_third && step.state == StepState::Dispatched && !step.has_result
        })
    {
        return Err(Broken(
            "cancelling the waiting copy freed the crash".to_string(),
        ));
    }
    let elsewhere = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &[
            "vm-smoke".to_string(),
            "tests::a_missing_piece_fails".to_string(),
        ],
    )
    .map_err(|_| Broken("the other project freed this crash".to_string()))?;
    if authorize(&mut repeats, elsewhere, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, elsewhere)
        || !record_run_result(&mut repeats, elsewhere, 101, "test result: FAILED", "")
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_third && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == elsewhere && step.has_result)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == missing && !step.has_result)
    {
        return Err(Broken("the other project freed this crash".to_string()));
    }
    let saved = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the grant was written into the log".to_string()))?;
    let Some(resumed) = replay(&saved) else {
        return Err(Broken("the grant was written into the log".to_string()));
    };
    let elsewhere_again = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &[
            "vm-smoke".to_string(),
            "tests::a_missing_piece_fails".to_string(),
        ],
    )
    .map_err(|_| Broken("the other project's next copy stayed held".to_string()))?;
    if saved
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
        || !resumed
            .iter()
            .any(|node| node.text == "exit 101\ntest result: FAILED\n")
    {
        return Err(Broken("the grant was written into the log".to_string()));
    }
    if authorize(&mut repeats, elsewhere_again, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, elsewhere_again)
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_third && step.state == StepState::Dispatched && !step.has_result
        })
    {
        return Err(Broken(
            "the other project's next copy stayed held".to_string(),
        ));
    }
    let elsewhere_third = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &[
            "vm-smoke".to_string(),
            "tests::a_missing_piece_fails".to_string(),
        ],
    )
    .map_err(|_| Broken("a crash on the other project held this one".to_string()))?;
    if !note_crash(&mut repeats, elsewhere_again)
        || record_run_result(
            &mut repeats,
            elsewhere_again,
            101,
            "test result: FAILED",
            "",
        )
        || cancel(&mut repeats, elsewhere_again)
        || step_state(&repeats, elsewhere_again) != Some(StepState::SettlementUnknown)
        || authorize(&mut repeats, elsewhere_third, Some("fixture-grant")).is_err()
        || dispatch(&mut repeats, elsewhere_third)
        || step_state(&repeats, elsewhere_third) != Some(StepState::Prepared)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_third && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == elsewhere && step.has_result)
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 101\ntest result: FAILED\n")
    {
        return Err(Broken(
            "a crash on the other project held this one".to_string(),
        ));
    }
    let ready_fourth = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("a result on this project freed the other crash".to_string()))?;
    if !record_run_result(&mut repeats, ready_third, 0, "test result: ok", "")
        || authorize(&mut repeats, ready_fourth, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, ready_fourth)
        || dispatch(&mut repeats, missing_third)
        || dispatch(&mut repeats, elsewhere_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, elsewhere_again) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || step_state(&repeats, elsewhere_third) != Some(StepState::Prepared)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_third && step.has_result)
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\ntest result: ok\n")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 101\ntest result: FAILED\n")
    {
        return Err(Broken(
            "a result on this project freed the other crash".to_string(),
        ));
    }
    let saved_both = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("a result on this project freed the other crash".to_string()))?;
    if saved_both
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken(
            "a result on this project freed the other crash".to_string(),
        ));
    }
    let demo_true = propose_run(&mut repeats, project, &["true".to_string()])
        .map_err(|_| Broken("a different program freed a crash".to_string()))?;
    let other_true = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &["true".to_string()],
    )
    .map_err(|_| Broken("a different program freed a crash".to_string()))?;
    let demo_true_again = propose_run(&mut repeats, project, &["true".to_string()])
        .map_err(|_| Broken("a different program freed a crash".to_string()))?;
    if authorize(&mut repeats, demo_true, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, other_true, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, demo_true_again, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, demo_true)
        || dispatch(&mut repeats, demo_true_again)
        || step_state(&repeats, demo_true_again) != Some(StepState::Prepared)
        || !dispatch(&mut repeats, other_true)
        || !record_run_result(
            &mut repeats,
            demo_true,
            0,
            "init: hello from vm smoke test",
            "",
        )
        || !dispatch(&mut repeats, demo_true_again)
        || !record_run_result(
            &mut repeats,
            other_true,
            0,
            "init: hello from vm smoke test",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || dispatch(&mut repeats, elsewhere_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, elsewhere_again) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || step_state(&repeats, elsewhere_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_fourth && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\ninit: hello from vm smoke test\n")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\ntest result: ok\n")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 101\ntest result: FAILED\n")
    {
        return Err(Broken("a different program freed a crash".to_string()));
    }
    let saved_hello = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("a different program freed a crash".to_string()))?;
    if saved_hello
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("a different program freed a crash".to_string()));
    }
    let demo_false = propose_run(&mut repeats, project, &["false".to_string()])
        .map_err(|_| Broken("a failed program freed a crash".to_string()))?;
    let other_false = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &["false".to_string()],
    )
    .map_err(|_| Broken("a failed program freed a crash".to_string()))?;
    let demo_false_again = propose_run(&mut repeats, project, &["false".to_string()])
        .map_err(|_| Broken("a failed program freed a crash".to_string()))?;
    if authorize(&mut repeats, demo_false, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, other_false, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, demo_false_again, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, demo_false)
        || dispatch(&mut repeats, demo_false_again)
        || step_state(&repeats, demo_false_again) != Some(StepState::Prepared)
        || !dispatch(&mut repeats, other_false)
        || record_run_result(
            &mut repeats,
            demo_false,
            0,
            "init: hello from vm smoke test",
            "",
        )
        || record_run_result(&mut repeats, demo_true_again, 1, "init: command failed", "")
        || !record_run_result(&mut repeats, demo_false, 1, "init: command failed", "")
        || !dispatch(&mut repeats, demo_false_again)
        || !record_run_result(&mut repeats, other_false, 1, "init: command failed", "")
        || dispatch(&mut repeats, missing_third)
        || dispatch(&mut repeats, elsewhere_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, elsewhere_again) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || step_state(&repeats, elsewhere_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_fourth && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats.steps.iter().any(|step| {
            step.id == demo_true_again && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 1\ninit: command failed\n")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\ninit: hello from vm smoke test\n")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\ntest result: ok\n")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 101\ntest result: FAILED\n")
    {
        return Err(Broken("a failed program freed a crash".to_string()));
    }
    let saved_failed = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("a failed program freed a crash".to_string()))?;
    if saved_failed
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("a failed program freed a crash".to_string()));
    }
    let edited = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_was_edited".to_string(),
        ],
    )
    .map_err(|_| Broken("an unread note closed the edited test".to_string()))?;
    let edited_again = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_was_edited".to_string(),
        ],
    )
    .map_err(|_| Broken("an unread note closed the edited test".to_string()))?;
    if authorize(&mut repeats, edited, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, edited_again, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, edited)
        || dispatch(&mut repeats, edited_again)
        || step_state(&repeats, edited_again) != Some(StepState::Prepared)
        || record_run_result(
            &mut repeats,
            edited,
            0,
            "project note hello from the project\ntest result: ok",
            "",
        )
        || record_run_result(
            &mut repeats,
            ready_fourth,
            0,
            "project note hello from the project\ntest result: ok",
            "",
        )
        || !record_run_result(&mut repeats, edited, 0, "test result: ok", "")
        || !dispatch(&mut repeats, edited_again)
        || dispatch(&mut repeats, missing_third)
        || dispatch(&mut repeats, elsewhere_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, elsewhere_again) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || step_state(&repeats, elsewhere_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_fourth && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats.steps.iter().any(|step| {
            step.id == demo_true_again && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats.steps.iter().any(|step| {
            step.id == demo_false_again && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == edited && step.has_result)
        || repeats
            .events
            .iter()
            .any(|node| node.text.contains("hello from the project"))
    {
        return Err(Broken("an unread note closed the edited test".to_string()));
    }
    let saved_edited = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("an unread note closed the edited test".to_string()))?;
    if saved_edited
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("an unread note closed the edited test".to_string()));
    }
    let notes = format!("{project}/notes.txt");
    if !observe(&mut repeats, &notes, 1, "hello from the project")
        || record_run_result(
            &mut repeats,
            edited_again,
            0,
            "project note hello again\ntest result: ok",
            "",
        )
        || record_run_result(
            &mut repeats,
            edited_again,
            0,
            "project note /tmp/out\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            edited_again,
            0,
            "project note hello from the project\ntest result: ok",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || dispatch(&mut repeats, elsewhere_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_fourth && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == edited_again && step.has_result)
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || !repeats.events.iter().any(|node| {
            node.text == "exit 0\nproject note hello from the project\ntest result: ok\n"
        })
        || repeats
            .events
            .iter()
            .any(|node| node.text.contains("hello again") || node.text.contains("/tmp"))
    {
        return Err(Broken("a read note was refused".to_string()));
    }
    let saved_note = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("a read note was refused".to_string()))?;
    if saved_note
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("a read note was refused".to_string()));
    }
    let files_again = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("the file list named a file that was not read".to_string()))?;
    let other_files = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &["files".to_string()],
    )
    .map_err(|_| Broken("the file list named a file that was not read".to_string()))?;
    if authorize(&mut repeats, files_again, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, other_files, Some("fixture-grant")).is_err()
        || dispatch(&mut repeats, files_again)
        || step_state(&repeats, files_again) != Some(StepState::Prepared)
        || !dispatch(&mut repeats, other_files)
        || record_run_result(&mut repeats, second, 0, "project file style.css", "")
        || record_run_result(&mut repeats, second, 0, "project file /tmp/out", "")
        || record_run_result(
            &mut repeats,
            second,
            0,
            "project file notes.txt\nproject note hello from the project",
            "",
        )
        || record_run_result(&mut repeats, other_files, 0, "project file notes.txt", "")
        || !record_run_result(&mut repeats, second, 0, "project file notes.txt", "")
        || !dispatch(&mut repeats, files_again)
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_fourth && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == other && step.state == StepState::Dispatched && !step.has_result)
        || !repeats.steps.iter().any(|step| {
            step.id == other_files && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == second && step.has_result)
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\nproject file notes.txt\n")
        || repeats.events.iter().any(|node| {
            node.text.contains("style.css")
                || node.text.contains("/tmp")
                || node.text.contains("hello again")
        })
    {
        return Err(Broken(
            "the file list named a file that was not read".to_string(),
        ));
    }
    let saved_files = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the file list named a file that was not read".to_string()))?;
    if saved_files
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken(
            "the file list named a file that was not read".to_string(),
        ));
    }
    let style = format!("{project}/style.css");
    if !observe(&mut repeats, &style, 1, "body{}")
        || record_run_result(&mut repeats, files_again, 0, "project file notes.txt", "")
        || record_run_result(&mut repeats, files_again, 0, "project file style.css", "")
        || record_run_result(&mut repeats, files_again, 0, "project file /tmp/out", "")
        || record_run_result(
            &mut repeats,
            other_files,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || !record_run_result(
            &mut repeats,
            files_again,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == ready_fourth && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats.steps.iter().any(|step| {
            step.id == other_files && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == files_again && step.has_result)
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("body{}")
        || !repeats
            .events
            .iter()
            .any(|node| node.text == "exit 0\nproject file notes.txt\nproject file style.css\n")
        || repeats
            .events
            .iter()
            .any(|node| node.text.contains("/tmp") || node.text.contains("hello again"))
    {
        return Err(Broken(
            "the file list dropped a file that was read".to_string(),
        ));
    }
    let saved_both_files = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the file list dropped a file that was read".to_string()))?;
    if saved_both_files
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken(
            "the file list dropped a file that was read".to_string(),
        ));
    }
    let other_ready = propose_run(
        &mut repeats,
        "localhost://Users/self/Projects/other",
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("the ready test quoted an unread tree".to_string()))?;
    if authorize(&mut repeats, other_ready, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, other_ready)
        || record_run_result(
            &mut repeats,
            other_ready,
            0,
            "project demo f607cd5605c6829e1174580603daee9e7001676e56f4ab9b8dcd080349ca0c5b\ntest result: ok",
            "",
        )
        || record_run_result(
            &mut repeats,
            ready_fourth,
            0,
            "project demo 157af2e20c421bfaf3ac59d51f059bd9b8fb1cf2e40a2b45e8b898771ff938f5\ntest result: ok",
            "",
        )
        || record_run_result(
            &mut repeats,
            ready_fourth,
            0,
            "project demo a1097f0d6ed225ad16b19f19d6a260816af54c74bfe82b11e4ce2020233497f1\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_fourth,
            0,
            "project demo f607cd5605c6829e1174580603daee9e7001676e56f4ab9b8dcd080349ca0c5b\ntest result: ok",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats.steps.iter().any(|step| {
            step.id == other_ready && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_fourth && step.has_result)
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("body{}")
        || !repeats.events.iter().any(|node| {
            node.text == "exit 0\nproject demo f607cd5605c6829e1174580603daee9e7001676e56f4ab9b8dcd080349ca0c5b\ntest result: ok\n"
        })
    {
        return Err(Broken(
            "the ready test quoted an unread tree".to_string(),
        ));
    }
    let saved_digest = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the ready test quoted an unread tree".to_string()))?;
    if saved_digest
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("the ready test quoted an unread tree".to_string()));
    }
    let ready_fifth = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("the old digest survived the stylesheet".to_string()))?;
    if !observe(&mut repeats, &style, 2, "h1{}")
        || authorize(&mut repeats, ready_fifth, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, ready_fifth)
        || record_run_result(
            &mut repeats,
            ready_fifth,
            0,
            "project demo f607cd5605c6829e1174580603daee9e7001676e56f4ab9b8dcd080349ca0c5b\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_fifth,
            0,
            "project demo d2cfc9d2f96f98ccb4eb283d6bb1ae49bb9ce7e3cdd7463eb190085ab6eedae1\ntest result: ok",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || step_state(&repeats, missing_third) != Some(StepState::Prepared)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_fifth && step.has_result)
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
        || !repeats.events.iter().any(|node| {
            node.text == "exit 0\nproject demo d2cfc9d2f96f98ccb4eb283d6bb1ae49bb9ce7e3cdd7463eb190085ab6eedae1\ntest result: ok\n"
        })
    {
        return Err(Broken(
            "the old digest survived the stylesheet".to_string(),
        ));
    }
    let saved_style = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the old digest survived the stylesheet".to_string()))?;
    if saved_style
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("the old digest survived the stylesheet".to_string()));
    }
    let files_after = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("the file list dropped the rewritten stylesheet".to_string()))?;
    if authorize(&mut repeats, files_after, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, files_after)
        || record_run_result(&mut repeats, files_after, 0, "project file notes.txt", "")
        || !record_run_result(
            &mut repeats,
            files_after,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == files_after && step.has_result)
    {
        return Err(Broken(
            "the file list dropped the rewritten stylesheet".to_string(),
        ));
    }
    let files_unread = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("an unread file entered the list".to_string()))?;
    if authorize(&mut repeats, files_unread, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, files_unread)
        || record_run_result(
            &mut repeats,
            files_unread,
            0,
            "project file notes.txt\nproject file style.css\nproject file index.html",
            "",
        )
        || record_run_result(
            &mut repeats,
            other_files,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || !record_run_result(
            &mut repeats,
            files_unread,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || !repeats.steps.iter().any(|step| {
            step.id == other_files && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == files_unread && step.has_result)
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
        || repeats
            .events
            .iter()
            .any(|node| node.text.contains("index.html"))
    {
        return Err(Broken("an unread file entered the list".to_string()));
    }
    let page = format!("{project}/index.html");
    let files_page = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("the page was read and left out of the list".to_string()))?;
    let ready_page = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("the page was read and left out of the list".to_string()))?;
    if !observe(&mut repeats, &page, 1, "<h1>demo</h1>")
        || authorize(&mut repeats, files_page, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, ready_page, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, files_page)
        || !dispatch(&mut repeats, ready_page)
        || record_run_result(
            &mut repeats,
            files_page,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || record_run_result(
            &mut repeats,
            other_files,
            0,
            "project file notes.txt\nproject file style.css\nproject file index.html",
            "",
        )
        || !record_run_result(
            &mut repeats,
            files_page,
            0,
            "project file notes.txt\nproject file style.css\nproject file index.html",
            "",
        )
        || record_run_result(
            &mut repeats,
            ready_page,
            0,
            "project demo d2cfc9d2f96f98ccb4eb283d6bb1ae49bb9ce7e3cdd7463eb190085ab6eedae1\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_page,
            0,
            "project demo e618ccee1e4be1e381946ef2476120157c4002b8f75895ed0d4c63c54d4ce79a\ntest result: ok",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || !repeats.steps.iter().any(|step| {
            step.id == other_files && step.state == StepState::Dispatched && !step.has_result
        })
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == files_page && step.has_result)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_page && step.has_result)
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
    {
        return Err(Broken(
            "the page was read and left out of the list".to_string(),
        ));
    }
    let saved_page = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the page was read and left out of the list".to_string()))?;
    if saved_page
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken(
            "the page was read and left out of the list".to_string(),
        ));
    }
    let ready_next = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("the rewritten page kept the old digest".to_string()))?;
    let files_next = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("the rewritten page kept the old digest".to_string()))?;
    if !observe(&mut repeats, &page, 2, "<h1>next</h1>")
        || authorize(&mut repeats, ready_next, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, files_next, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, ready_next)
        || !dispatch(&mut repeats, files_next)
        || record_run_result(
            &mut repeats,
            ready_next,
            0,
            "project demo e618ccee1e4be1e381946ef2476120157c4002b8f75895ed0d4c63c54d4ce79a\ntest result: ok",
            "",
        )
        || record_run_result(
            &mut repeats,
            files_next,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || !record_run_result(
            &mut repeats,
            files_next,
            0,
            "project file notes.txt\nproject file style.css\nproject file index.html",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_next,
            0,
            "project demo c96eb153a09434c8ed7149a8fd9044711a5215a20197f06179113a1b1530f761\ntest result: ok",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>next</h1>")
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_next && step.has_result)
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == files_next && step.has_result)
    {
        return Err(Broken(
            "the rewritten page kept the old digest".to_string(),
        ));
    }
    let saved_next = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the rewritten page kept the old digest".to_string()))?;
    if saved_next
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("the rewritten page kept the old digest".to_string()));
    }
    let ready_older = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("the older page did not become current".to_string()))?;
    if observe(&mut repeats, &page, 2, "<h1>other</h1>")
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>next</h1>")
        || !observe(&mut repeats, &page, 1, "<h1>demo</h1>")
        || authorize(&mut repeats, ready_older, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, ready_older)
        || record_run_result(
            &mut repeats,
            ready_older,
            0,
            "project demo c96eb153a09434c8ed7149a8fd9044711a5215a20197f06179113a1b1530f761\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_older,
            0,
            "project demo e618ccee1e4be1e381946ef2476120157c4002b8f75895ed0d4c63c54d4ce79a\ntest result: ok",
            "",
        )
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&repeats.events, &page, 2).as_deref() != Some("<h1>next</h1>")
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || !repeats
            .steps
            .iter()
            .any(|step| step.id == ready_older && step.has_result)
    {
        return Err(Broken(
            "the older page did not become current".to_string(),
        ));
    }
    let saved_older = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("the older page did not become current".to_string()))?;
    if saved_older
        .windows(b"fixture-grant".len())
        .any(|window| window == b"fixture-grant")
    {
        return Err(Broken("the older page did not become current".to_string()));
    }
    let Some(resumed) = replay(&saved_older) else {
        return Err(Broken(
            "reading the log back lost the current page".to_string(),
        ));
    };
    if current_observed_text(&resumed, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&resumed, &page, 2).as_deref() != Some("<h1>next</h1>")
        || current_observed_text(&resumed, &notes).as_deref() != Some("hello from the project")
        || current_observed_text(&resumed, &style).as_deref() != Some("h1{}")
        || saved_older
            .windows(b"fixture-grant".len())
            .any(|window| window == b"fixture-grant")
    {
        return Err(Broken(
            "reading the log back lost the current page".to_string(),
        ));
    }
    let before_refusal = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("a host path joined the project".to_string()))?;
    if observe(&mut repeats, "/tmp/page.html", 1, "<h1>no</h1>")
        || observe(
            &mut repeats,
            "localhost://Users/self/Projects/demo/../index.html",
            1,
            "<h1>no</h1>",
        )
        || observe(
            &mut repeats,
            "localhost://Users/self/Projects/demo/my page",
            1,
            "<h1>no</h1>",
        )
        || observe(&mut repeats, "", 1, "<h1>no</h1>")
        || model_bytes(&repeats.events).as_ref() != Some(&before_refusal)
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&repeats.events, &page, 2).as_deref() != Some("<h1>next</h1>")
    {
        return Err(Broken("a host path joined the project".to_string()));
    }
    let files_clean = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("a host path joined the project".to_string()))?;
    let ready_clean = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("a host path joined the project".to_string()))?;
    if authorize(&mut repeats, files_clean, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, ready_clean, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, files_clean)
        || !dispatch(&mut repeats, ready_clean)
        || record_run_result(&mut repeats, files_clean, 0, "project file /tmp/out", "")
        || record_run_result(
            &mut repeats,
            files_clean,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || record_run_result(
            &mut repeats,
            ready_clean,
            0,
            "project demo c96eb153a09434c8ed7149a8fd9044711a5215a20197f06179113a1b1530f761\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            files_clean,
            0,
            "project file notes.txt\nproject file style.css\nproject file index.html",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_clean,
            0,
            "project demo e618ccee1e4be1e381946ef2476120157c4002b8f75895ed0d4c63c54d4ce79a\ntest result: ok",
            "",
        )
        || compact(&mut repeats, COMPACTION_SUMMARY)
        || compact(&mut repeats, "/tmp/summary")
        || dispatch(&mut repeats, missing_third)
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
    {
        return Err(Broken(
            "a host path joined the project".to_string(),
        ));
    }
    let saved_clean = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("a host path joined the project".to_string()))?;
    let Some(resumed_clean) = replay(&saved_clean) else {
        return Err(Broken("a host path joined the project".to_string()));
    };
    if current_observed_text(&resumed_clean, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&resumed_clean, &page, 2).as_deref() != Some("<h1>next</h1>")
        || saved_clean
            .windows(b"fixture-grant".len())
            .any(|window| window == b"fixture-grant")
        || saved_clean
            .windows(b"/tmp".len())
            .any(|window| window == b"/tmp")
    {
        return Err(Broken("a host path joined the project".to_string()));
    }
    let epoch_before = repeats.epoch;
    admit_system(&mut repeats, SYSTEM_HEAD, false);
    if system_head(&repeats.events) != Some(SYSTEM_HEAD)
        || repeats
            .events
            .first()
            .is_none_or(|node| node.role != Role::System || node.source != NodeSource::Head)
        || repeats.epoch <= epoch_before
        || !compact(&mut repeats, COMPACTION_SUMMARY)
        || system_head(&repeats.events) != Some(SYSTEM_HEAD)
        || compact(&mut repeats, COMPACTION_SUMMARY)
        || compact(&mut repeats, "")
        || compact(&mut repeats, "/tmp/summary")
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&repeats.events, &page, 2).as_deref() != Some("<h1>next</h1>")
        || current_observed_text(&repeats.events, &notes).as_deref()
            != Some("hello from the project")
        || current_observed_text(&repeats.events, &style).as_deref() != Some("h1{}")
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
        || dispatch(&mut repeats, missing_third)
    {
        return Err(Broken("shortening dropped the current page".to_string()));
    }
    let files_kept = propose_run(&mut repeats, project, &["files".to_string()])
        .map_err(|_| Broken("shortening dropped the current page".to_string()))?;
    let ready_kept = propose_run(
        &mut repeats,
        project,
        &[
            "vm-smoke".to_string(),
            "tests::project_is_ready".to_string(),
        ],
    )
    .map_err(|_| Broken("shortening dropped the current page".to_string()))?;
    if authorize(&mut repeats, files_kept, Some("fixture-grant")).is_err()
        || authorize(&mut repeats, ready_kept, Some("fixture-grant")).is_err()
        || !dispatch(&mut repeats, files_kept)
        || !dispatch(&mut repeats, ready_kept)
        || record_run_result(
            &mut repeats,
            files_kept,
            0,
            "project file notes.txt\nproject file style.css",
            "",
        )
        || record_run_result(
            &mut repeats,
            ready_kept,
            0,
            "project demo c96eb153a09434c8ed7149a8fd9044711a5215a20197f06179113a1b1530f761\ntest result: ok",
            "",
        )
        || !record_run_result(
            &mut repeats,
            files_kept,
            0,
            "project file notes.txt\nproject file style.css\nproject file index.html",
            "",
        )
        || !record_run_result(
            &mut repeats,
            ready_kept,
            0,
            "project demo e618ccee1e4be1e381946ef2476120157c4002b8f75895ed0d4c63c54d4ce79a\ntest result: ok",
            "",
        )
    {
        return Err(Broken(
            "shortening dropped the current page".to_string(),
        ));
    }
    let saved_short = model_bytes(&repeats.events)
        .ok_or_else(|| Broken("shortening dropped the current page".to_string()))?;
    let Some(resumed_short) = replay(&saved_short) else {
        return Err(Broken("shortening dropped the current page".to_string()));
    };
    if system_head(&resumed_short) != Some(SYSTEM_HEAD)
        || current_observed_text(&resumed_short, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&resumed_short, &page, 2).as_deref() != Some("<h1>next</h1>")
        || saved_short
            .windows(b"fixture-grant".len())
            .any(|window| window == b"fixture-grant")
        || saved_short
            .windows(b"/tmp".len())
            .any(|window| window == b"/tmp")
    {
        return Err(Broken("shortening dropped the current page".to_string()));
    }
    let epoch_for_list = repeats.epoch;
    let listed = version_list(&repeats.events, &page);
    if listed
        != [
            (1, "<h1>demo</h1>".to_string()),
            (2, "<h1>next</h1>".to_string()),
        ]
        || !version_list(&repeats.events, "/tmp/page.html").is_empty()
        || !version_list(&repeats.events, "").is_empty()
        || repeats.epoch != epoch_for_list
        || propose_restore(&mut repeats, &page, 2) != Err("stale")
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
    {
        return Err(Broken("the version list granted a restore".to_string()));
    }
    let restore = propose_restore(&mut repeats, &page, 1)
        .map_err(|_| Broken("the version list granted a restore".to_string()))?;
    if !repeats.steps.iter().any(|step| {
        step.id == restore
            && step.kind == ProposalKind::Restore
            && step.new == "<h1>demo</h1>"
            && step.grant.is_none()
            && step.state == StepState::Prepared
    }) || dispatch(&mut repeats, restore)
        || step_state(&repeats, restore) != Some(StepState::Denied)
        || current_observed_text(&repeats.events, &page).as_deref() != Some("<h1>demo</h1>")
        || observed_text_at(&repeats.events, &page, 2).as_deref() != Some("<h1>next</h1>")
        || step_state(&repeats, missing) != Some(StepState::SettlementUnknown)
    {
        return Err(Broken("the version list granted a restore".to_string()));
    }
    let stored = encode_journal(&journal, &[0; 32]);
    let resumed = stored.as_deref().map(decode_journal);
    if !matches!(
        &resumed,
        Some(Ok((back, prev, _))) if *back == without_grants(&journal) && *prev == [0; 32]
    ) {
        return Err(Broken(
            "the journal did not round-trip through format 2".to_string(),
        ));
    }
    validate_document_plan(&fixed_plan).map_err(|reason| Broken(reason.to_string()))
}
