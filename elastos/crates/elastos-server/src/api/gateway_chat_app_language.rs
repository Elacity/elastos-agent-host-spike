//! The language of the person who opened Chat. The app has its own sentences in
//! each language and draws them itself, so Home tells it which one, and says
//! what Home writes in it as well.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use axum::http::{header, HeaderMap};
use serde_json::Value;

use super::{lock, GatewayState, HomeLaunchTokenContext};
use crate::api::gateway::gateway_home_system;

/// What each person's browser asked for when it opened Chat. Home's page says
/// the language that it shows, so this is also what the person reads around it.
static ASKED: Mutex<BTreeMap<(PathBuf, String), &'static str>> = Mutex::new(BTreeMap::new());

fn who(state: &GatewayState, context: &HomeLaunchTokenContext) -> (PathBuf, String) {
    (state.data_dir.clone(), context.principal_id().to_string())
}

/// Chat opens, and this page asks for it.
pub(in crate::api::gateway) fn browser_speaks(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    headers: &HeaderMap,
) {
    let list = headers.get(header::ACCEPT_LANGUAGE);
    let list = list.and_then(|list| list.to_str().ok());
    let language = list.and_then(crate::words::asked).unwrap_or("en");
    lock(&ASKED).insert(who(state, context), language);
}

/// What the person chose in System, or else the language of their browser.
pub(super) fn of(state: &GatewayState, context: &HomeLaunchTokenContext) -> String {
    let chosen = gateway_home_system::home_language(&state.data_dir, context);
    // A choice that cannot be read now is no other choice.
    let chosen = chosen.ok();
    let chosen =
        chosen.filter(|language| !gateway_home_system::home_language_is_automatic(language));
    chosen.unwrap_or_else(|| {
        let asked = lock(&ASKED).get(&who(state, context)).copied();
        asked.unwrap_or("en").to_string()
    })
}

/// Home's own sentences of an answer. Names and texts of people stand in other
/// fields and stay as they are.
pub(super) fn say_again(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    answer: &mut Value,
) {
    let refused = answer["status"] == "error";
    let said = match refused {
        true => answer.as_object_mut(),
        false => answer["data"].as_object_mut(),
    };
    let Some(said) = said else { return };
    let fields = ["message", "detail", "notice", "closed", "why"];
    let mut texts: Vec<&mut String> = Vec::new();
    for (name, value) in said.iter_mut() {
        if let (true, Value::String(text)) = (fields.contains(&name.as_str()), value) {
            texts.push(text);
        }
    }
    if texts.is_empty() {
        return;
    }
    let language = of(state, context);
    for text in texts {
        *text = crate::words::again_in(&language, text);
    }
}
