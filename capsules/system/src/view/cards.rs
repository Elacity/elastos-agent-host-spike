//! Lists whose entries are cards: models, agents and chains.

use super::*;

/// The button that does this to the one with this key.
pub(super) fn act(list: &str, what: &str, key: &str) -> String {
    format!("{list}.{what}.{}", tag(key))
}

/// One card for each. Every button on it is reached with Tab, a mouse and a
/// finger alike.
pub(super) fn cards<T>(
    page: &mut Paper,
    list: &str,
    all: &[T],
    mut card: impl FnMut(&mut Paper, &str, &T),
) {
    for (at, one) in all.iter().take(MOST_CARDS).enumerate() {
        card(page, &format!("{list}.{at}"), one);
    }
    if all.len() > MOST_CARDS {
        let more = count((all.len() - MOST_CARDS) as u64);
        let more = format!("And {more} more. Home's own page shows all.");
        page.caption(format!("{list}.more"), &more);
    }
}

pub(super) fn head(page: &mut Paper, id: &str, name: &str, state: &str, tone: Tone) {
    page.row(format!("{id}.head"), |page| {
        page.heading(format!("{id}.name"), 3, name);
        if !state.is_empty() {
            page.badge(format!("{id}.state"), state, tone);
        }
    });
}

pub(super) fn here_card(page: &mut Paper, id: &str, model: &Here) {
    let name = line(&model.name, LONGEST_NAME);
    let (state, tone) = match model.state.as_str() {
        "ready" => ("Ready", Tone::Good),
        "finishing" => ("Finishing setup…", Tone::Neutral),
        "stopped" => ("On this Home, not running", Tone::Warning),
        "getting" if model.waits => ("Waiting for room", Tone::Warning),
        "getting" => ("Getting it…", Tone::Accent),
        "ending" => ("Stopping…", Tone::Neutral),
        "failed" => ("Getting it failed", Tone::Warning),
        _ => ("Not on this Home yet", Tone::Neutral),
    };
    page.group(format!("{id}.card"), &name, Arrangement::Card, |page| {
        head(page, id, &name, state, tone);
        match (model.state.as_str(), model.done, model.of) {
            ("getting", Some(done), Some(of)) if of > 0 => {
                let progress = Progress {
                    label: format!("{} of {}", size(done.min(of)), size(of)),
                    done: done.min(of),
                    of,
                    cancel: false,
                };
                page.put(format!("{id}.progress"), Body::Progress(progress));
            }
            _ => {
                if let Some(bytes) = model.size.map(size) {
                    let bytes = match model.state.as_str() {
                        "not_here" | "failed" => format!("{bytes} to get"),
                        _ => bytes,
                    };
                    page.text(format!("{id}.size"), &bytes);
                }
            }
        }
        let why = model.why.as_deref();
        let why = why.filter(|_| model.state != "ready").and_then(why_not);
        match why {
            Some(why) => page.status(format!("{id}.why"), why, Tone::Warning),
            None if model.state == "not_here" => {
                let fits = match model.memory.as_str() {
                    "fits" => "Fits the memory of the computer that runs Home.",
                    "insufficient" => {
                        "Needs more memory than the computer that runs Home has. Choose a smaller \
                         model."
                    }
                    _ => {
                        "Home could not check the memory of its computer. Ask an admin of this \
                         Home to check the memory limits."
                    }
                };
                page.text(format!("{id}.memory"), fits);
            }
            None => {}
        }
        if model.kept {
            page.caption(format!("{id}.kept"), "You keep it on this Home.");
        }
        if model.state == "ready" && !model.id.is_empty() {
            page.button(
                act("here", "use", &model.id),
                "Use in Assistant",
                Look::Plain,
                true,
            );
        }
    });
}

/// What keeps a model from being used, and what helps.
fn why_not(why: &str) -> Option<&'static str> {
    Some(match why {
        "unprivileged_user_namespaces" => {
            "This Linux keeps a model from starting until an admin of this computer allows it \
             once. The install guide shows how: \
             github.com/elastos/elastos-runtime/blob/HEAD/docs/INSTALL.md#models-on-linux"
        }
        "authorization_unavailable" => "It stopped. Open Manage models to check access.",
        "policy_unavailable" => "It stopped. The rules for models are unavailable.",
        "capacity_unavailable" => {
            "Not enough free disk space for this model. Free some space, then try again in Manage \
             models."
        }
        "download_interrupted" => {
            "The download stopped before it finished. Try again in Manage models."
        }
        "storage_service_unavailable" => {
            "The storage service is unavailable. Try again when it is running."
        }
        "cache_budget_unavailable" => {
            "This model does not fit the room for models. Remove one that you do not need, or \
             choose a smaller one."
        }
        "memory_budget_unavailable" => {
            "This model needs more memory than models may use here. Choose a smaller one."
        }
        "model_memory_insufficient" => {
            "Needs more memory than the computer that runs Home has. Choose a smaller model."
        }
        "model_memory_observation_unavailable" => {
            "Home could not check the memory of its computer. Ask an admin of this Home to check \
             the memory limits."
        }
        "request_expired" => {
            "This request is no longer valid. Check the clock of this device and of the computer \
             that runs Home, then try again."
        }
        "content_unavailable" => "The files of the model could not be read.",
        "local_storage_unavailable" => "The files of the model could not be written.",
        "verification_failed" => "The files of the model are not what its publisher signed.",
        "preparation_unavailable" => "It could not be made ready.",
        "activation_unavailable" => "Local AI could not start. The model stays on this Home.",
        "unsupported_host" => "Local AI is not supported on the computer that runs Home.",
        "source_engine_required" => "This Home from source needs its local model engine first.",
        "catalog_updated" => "The list of models has changed. Choose it again in Manage models.",
        _ => return None,
    })
}

pub(super) fn hosted_card(page: &mut Paper, id: &str, model: &Hosted) {
    let name = match model.name.trim() {
        "" => "Hosted model".into(),
        name => line(name, LONGEST_NAME),
    };
    let by = if model.by.is_empty() {
        "Hosted"
    } else {
        &model.by
    };
    let state = match model.state.as_str() {
        "ended" => "Approval ended",
        "ask" => "Needs Inbox review",
        "paused" => "Does not work here yet",
        "web" => "Needs web access",
        _ => "",
    };
    page.group(format!("{id}.card"), &name, Arrangement::Card, |page| {
        head(page, id, &name, state, Tone::Warning);
        page.text(format!("{id}.by"), &format!("{by} · {}", model.model));
        if model.answers {
            let can = model.state != "paused";
            let name = "Use in Assistant";
            page.button(act("hosted", "use", &model.id), name, Look::Plain, can);
        }
    });
}

pub(super) fn shared_card(page: &mut Paper, id: &str, model: &Shared) {
    let name = match model.name.trim() {
        "" => "AI model".into(),
        name => line(name, LONGEST_NAME),
    };
    let people = match model.people {
        1 => "Shared with 1 person".to_string(),
        many => format!("Shared with {many} people"),
    };
    page.group(format!("{id}.card"), &name, Arrangement::Card, |page| {
        head(page, id, &name, "", Tone::Neutral);
        page.text(format!("{id}.people"), &people);
        if model.can_stop {
            let stop = act("shared", "stop", &model.id);
            page.button(stop, "Stop sharing", Look::Danger, true);
        }
    });
}
