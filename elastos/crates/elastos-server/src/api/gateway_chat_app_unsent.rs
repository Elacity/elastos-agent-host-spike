//! What a person wrote in Chat and did not send. Chat that was closed gets it
//! back when it is opened again.
//!
//! Home has it in memory only, for this person in this sign-in. When they sign
//! out or the sign-in runs out, nobody gets it any more, and within a minute it
//! is gone. When Home is locked it is gone at once.

use super::*;

/// For one chat: four times what its field takes (`MAX_LINES`), for the texts of
/// several windows come together here. What protects Home is `MOST_BYTES`, for all
/// chats of a person. Chat's tests hold this number against the field.
const LONGEST: usize = 256 * 1024;
const MOST_CONVERSATIONS: usize = 200;
const MOST_BYTES: usize = 1024 * 1024;
const LOOK_WHETHER_IT_IS_OVER: Duration = Duration::from_secs(60);

pub(super) struct Text {
    pub(super) text: String,
    /// Home may have got it under this name, so it goes out under the same one.
    pub(super) request: Option<String>,
    pub(super) tried: Option<Tried>,
    /// It stays with what is left when the message before has gone.
    pub(super) left: bool,
    /// More than words went out under that name. Chat says so when it is back.
    pub(super) beside: bool,
}

/// The words that went out under that name, and what was written since.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tried {
    text: String,
    /// Others that went in Community before the rest was written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    between: Vec<Between>,
    rest: String,
    /// The name of the rest, when that is on its way too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Between {
    text: String,
    request: String,
}

impl Text {
    fn parts(&self) -> impl Iterator<Item = usize> + '_ {
        let tried = self.tried.iter();
        let tried = tried.flat_map(|it| {
            let between = it.between.iter().map(|it| it.text.len() + it.request.len());
            between.chain([it.text.len(), it.rest.len()])
        });
        std::iter::once(self.text.len()).chain(tried)
    }

    /// Home has this message, so its words wait no more, and all others do.
    fn arrived(&mut self, request: &str) {
        let first = self.request.clone();
        let mut all = match self.tried.clone() {
            None => vec![(self.text.clone(), first)],
            Some(tried) => {
                let between = tried.between.into_iter();
                let between = between.map(|it| (it.text, Some(it.request)));
                let all = std::iter::once((tried.text, first)).chain(between);
                all.chain([(tried.rest, tried.next)]).collect()
            }
        };
        let Some(at) = all.iter().position(|it| it.1.as_deref() == Some(request)) else {
            return;
        };
        all.remove(at);
        self.beside &= at > 0;
        // One message alone under its name may have arrived: nobody calls it left.
        self.left &= at == 0 || at < all.len();
        let words: Vec<&str> = all.iter().map(|it| it.0.as_str()).collect();
        self.text = words.join("\n");
        let mut all = all.into_iter();
        let (text, request) = all.next().unwrap_or_default();
        self.request = request;
        self.tried = all.next_back().map(|(rest, next)| Tried {
            text,
            between: all
                .filter_map(|(text, request)| {
                    let request = request?;
                    Some(Between { text, request })
                })
                .collect(),
            rest,
            next,
        });
    }

    fn bytes(&self) -> usize {
        self.parts().sum()
    }
}

struct Kept {
    data_dir: std::path::PathBuf,
    context: HomeLaunchTokenContext,
    texts: BTreeMap<String, Text>,
}

fn all() -> MutexGuard<'static, BTreeMap<String, Kept>> {
    static KEPT: Mutex<BTreeMap<String, Kept>> = Mutex::new(BTreeMap::new());
    lock(&KEPT)
}

pub(super) fn kept(state: &GatewayState, person: &room::ChatPerson) -> Value {
    let all = all();
    let theirs = all.get(&whose(state, person));
    let texts = theirs.into_iter().flat_map(|kept| &kept.texts);
    let texts = texts.map(|(conversation, it)| {
        let mut kept =
            json!({ "conversation": conversation, "text": it.text, "request": it.request });
        if let Some(tried) = &it.tried {
            kept["tried"] = json!(tried);
        }
        if it.left {
            kept["left"] = json!(true);
        }
        if it.beside {
            kept["beside"] = json!(true);
        }
        kept
    });
    json!({ "texts": texts.collect::<Vec<_>>() })
}

pub(super) fn keep(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    text: Text,
) -> Value {
    let too_much = || refused("refused", say!("server.this_text_is_too_long_to_keep"));
    if text.parts().any(|bytes| bytes > LONGEST) || conversation.len() > 512 {
        return too_much();
    }
    let mut all = all();
    let who = whose(state, person);
    if text.text.trim().is_empty() {
        if let Some(theirs) = all.get_mut(&who) {
            theirs.texts.remove(conversation);
        }
        return done(json!({}));
    }
    let new = !all.contains_key(&who);
    let theirs = all.entry(who.clone()).or_insert_with(|| Kept {
        data_dir: state.data_dir.clone(),
        context: person.context.clone(),
        texts: BTreeMap::new(),
    });
    let others = theirs.texts.iter().filter(|(id, _)| *id != conversation);
    let (count, bytes) = others.fold((0, 0), |(count, bytes), (_, it)| {
        (count + 1, bytes + it.bytes())
    });
    if count >= MOST_CONVERSATIONS || bytes + text.bytes() > MOST_BYTES {
        return too_much();
    }
    theirs.texts.insert(conversation.to_string(), text);
    drop(all);
    if was_locked(state) {
        return refused("unavailable", AGAIN);
    }
    if new {
        tokio::spawn(forget_when_over(who));
    }
    done(json!({}))
}

/// Home has taken this message, so its text waits no more, also when the app
/// ended before it heard so. What was written after it goes on waiting.
pub(super) fn sent(
    state: &GatewayState,
    person: &room::ChatPerson,
    conversation: &str,
    request: &str,
) {
    let mut all = all();
    let Some(theirs) = all.get_mut(&whose(state, person)) else {
        return;
    };
    let Some(it) = theirs.texts.get_mut(conversation) else {
        return;
    };
    // In Community the next message does not wait for the one before.
    it.arrived(request);
    if it.text.trim().is_empty() {
        theirs.texts.remove(conversation);
    }
}

/// Lets go of every text whose sign-in is over.
pub(super) fn forget_what_is_over() {
    let known: Vec<String> = all().keys().cloned().collect();
    for who in &known {
        is_over(who);
    }
}

pub(super) fn forget_home(home: &str) {
    all().retain(|who, _| !who.starts_with(home));
}

#[cfg(test)]
pub(super) fn remembers(home: &str) -> usize {
    all().keys().filter(|who| who.starts_with(home)).count()
}

/// `true` once the sign-in is over, and then its texts are gone. A lock of Home
/// waits for this list, so nothing is asked while it is held.
fn is_over(who: &str) -> bool {
    let kept = all().get(who).map(|kept| {
        let (data_dir, context) = (&kept.data_dir, &kept.context);
        (data_dir.clone(), context.clone())
    });
    let Some((data_dir, context)) = kept else {
        return true;
    };
    let ends = super::super::home_session_expiry(&data_dir, &context);
    let over = ends.is_none_or(|ends| ends <= super::super::now_ts());
    if over {
        all().remove(who);
    }
    over
}

async fn forget_when_over(who: String) {
    loop {
        tokio::time::sleep(LOOK_WHETHER_IT_IS_OVER).await;
        if is_over(&who) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chat has the same rule, in its own words. Both go through this one table: here,
    /// and in Chat's tests.
    #[test]
    fn what_arrived_waits_no_more_by_the_table_that_chat_has_too() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../../../../capsules/chat-room/app/src/tests/arrived.json"
        ))
        .unwrap();
        assert!(rows.len() >= 12);
        for row in rows {
            let before = &row["before"];
            let mut it = Text {
                text: before["text"].as_str().unwrap().to_string(),
                request: before["request"].as_str().map(str::to_string),
                tried: serde_json::from_value(before["tried"].clone()).unwrap(),
                left: before["left"] == true,
                beside: before["beside"] == true,
            };
            it.arrived(row["arrives"].as_str().unwrap());
            let after = json!({ "text": it.text, "request": it.request, "tried": it.tried,
                "left": it.left, "beside": it.beside });
            assert_eq!(after, row["after"], "{}", row["name"]);
        }
    }
}
