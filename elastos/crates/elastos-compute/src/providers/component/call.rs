//! `elastos:carrier/call@0.1.0`: an app of one person asks an app of another.
//!
//! Home names who asks, finds the other person's Home and waits. This side
//! only puts the call in order. An app that does not name the package cannot
//! reach these names with `elastos:core/providers` either.
use super::files::ask_home;
use super::handles::carrier::call;
use super::handles::{Access, Held, Whom, TOO_MANY};
use super::*;
use call::{Question, Reply};
use serde_json::json;
use wasmtime::component::Resource;

pub(super) const CARRIER_PIN: &str = "elastos:carrier@0.1";

/// The most bytes of one question and of one answer.
const MOST: usize = 64 * 1024;
/// The most bytes of the other app's own words.
const MOST_WORDS: usize = 1000;

fn unclear() -> V2BusError {
    // The other app may have done it.
    V2BusError::Timeout("Home's answer to this call is not complete".into())
}

fn decoded(text: &serde_json::Value) -> Option<Vec<u8>> {
    decode_b64(text.as_str()?)
}

fn reply(data: &serde_json::Value) -> Option<Reply> {
    match data["failed"].as_str() {
        Some(why) => Some(Reply::Failed(why.to_owned())),
        None => decoded(&data["done"]).map(Reply::Done),
    }
}

/// A question, and who asks it as this app knows them. Who that is stays in
/// Home.
struct Asked {
    whom: Whom,
    id: String,
    operation: String,
    body: Vec<u8>,
}

fn asked(data: &serde_json::Value) -> Option<Asked> {
    let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
    let from = &data["from"];
    Some(Asked {
        whom: Whom {
            conversation: text(&from["conversation"])?,
            name: text(&from["name"])?,
        },
        id: text(&data["id"])?,
        operation: text(&data["operation"])?,
        body: decoded(&data["body"])?,
    })
}

fn within(bytes: usize, most: usize) -> V2Result<()> {
    match bytes <= most {
        true => Ok(()),
        false => Err(V2BusError::Invalid(format!("at most {most} bytes"))),
    }
}

impl call::Host for ComponentState {}
impl call::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn ask(
        access: &Access,
        permission: Resource<Held>,
        to: Resource<Whom>,
        service: String,
        operation: String,
        body: Vec<u8>,
    ) -> V2Result<Reply> {
        within(body.len(), MOST)?;
        let to = access.with(|mut access| access.get().handles.person(&to).conversation.clone());
        let name = format!("elastos://connections/ask/{service}");
        let body = json!({
            "to": to, "service": service, "operation": operation, "body": encode_b64(&body),
        });
        let data = ask_home(access, "ask", permission, name, body).await?;
        reply(&data).ok_or_else(unclear)
    }

    async fn next(
        access: &Access,
        permission: Resource<Held>,
        service: String,
    ) -> V2Result<Question> {
        let name = format!("elastos://connections/answer/{service}");
        let body = json!({ "service": service });
        // A question that the app gets has a person to it, so a place for one is
        // looked for before Home hands a question out.
        let place = access.with(|mut access| access.get().handles.place());
        let place = place.ok_or_else(|| V2BusError::Unavailable(TOO_MANY.into()))?;
        let data = ask_home(access, "next", permission, name, body).await?;
        let question = asked(&data).ok_or_else(unclear)?;
        let from = access.with(|mut access| access.get().handles.give_person(question.whom, place));
        Ok(Question {
            id: question.id,
            from,
            operation: question.operation,
            body: question.body,
        })
    }

    async fn answer(
        access: &Access,
        permission: Resource<Held>,
        service: String,
        id: String,
        answer: Reply,
    ) -> V2Result<()> {
        let answer = match answer {
            Reply::Done(body) => {
                within(body.len(), MOST)?;
                json!({ "done": encode_b64(&body) })
            }
            Reply::Failed(why) => {
                within(why.len(), MOST_WORDS)?;
                json!({ "failed": why })
            }
        };
        let name = format!("elastos://connections/answer/{service}");
        let body = json!({ "service": service, "id": id, "reply": answer });
        ask_home(access, "answer", permission, name, body)
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::super::files::tests::home_that_says;
    use super::super::handles::{known, lent};
    use super::*;
    use call::HostWithStore as Call;
    use serde_json::Value;

    const ASK: &str = "elastos://connections/ask/chess.example";
    const ANSWER: &str = "elastos://connections/answer/chess.example";
    const CHESS: &str = "chess.example";

    type Asked = Arc<Mutex<Vec<Value>>>;

    fn app(names_it: bool, answer: Value) -> (Store<ComponentState>, Asked) {
        let (mut store, asked) = home_that_says(answer);
        let state = store.data_mut();
        // Only apps of the agreed form have this interface.
        state.form = Form::Handles;
        state.connections = names_it;
        let mut book = state.grants.lock().unwrap();
        assert!(book.hold("may-ask", ASK, "message"));
        assert!(book.hold("may-answer", ANSWER, "message"));
        drop(book);
        (store, asked)
    }

    macro_rules! call {
        ($store:expr, ask($permission:expr, $to:expr, $($argument:expr),*)) => {
            $store
                .run_concurrent(async |access| {
                    let (permission, to) = (lent(access, $permission), known(access, $to));
                    <HasSelf<ComponentState> as Call<ComponentState>>::ask(access, permission, to, $($argument),*).await
                })
                .await
                .unwrap()
        };
        ($store:expr, $name:ident($permission:expr, $($argument:expr),*)) => {
            $store
                .run_concurrent(async |access| {
                    let permission = lent(access, $permission);
                    <HasSelf<ComponentState> as Call<ComponentState>>::$name(access, permission, $($argument),*).await
                })
                .await
                .unwrap()
        };
    }

    #[tokio::test]
    async fn a_question_names_a_person_and_brings_the_other_apps_reply() {
        let words = json!({"status": "ok", "data": {"failed": "not my turn"}});
        for (answer, expected) in [
            (
                json!({"status": "ok", "data": {"done": "bW92ZQ=="}}),
                Ok(&b"move"[..]),
            ),
            (words, Err("not my turn")),
        ] {
            let (mut app, asked) = app(true, answer);
            let (to, body) = ("word-of-bob", b"e4".to_vec());
            let reply = call!(app, ask("may-ask", to, CHESS.into(), "move".into(), body));
            match (reply.unwrap(), expected) {
                (Reply::Done(got), Ok(body)) => assert_eq!(got, body),
                (Reply::Failed(got), Err(why)) => assert_eq!(got, why),
                (got, _) => panic!("{got:?}"),
            }
            let asked = asked.lock().unwrap();
            assert_eq!(
                (&asked[0]["uri"], &asked[0]["operation"]),
                (&ASK.into(), &"ask".into())
            );
            let expected = json!({
                "to": "word-of-bob", "service": CHESS, "operation": "move", "body": "ZTQ=",
            });
            assert_eq!(asked[0]["body"], expected);
        }
    }

    #[tokio::test]
    async fn an_app_gets_a_question_and_answers_it() {
        let ada = json!({"conversation": "word-of-ada", "name": "Ada"});
        let data = json!({"id": "7", "from": ada, "operation": "move", "body": "ZTQ="});
        let (mut asking, _) = app(true, json!({"status": "ok", "data": data}));
        let got = call!(asking, next("may-answer", CHESS.into())).unwrap();
        assert_eq!(
            (&got.id[..], &got.operation[..], &got.body[..]),
            ("7", "move", &b"e4"[..])
        );
        // The app gets a person to it, and never who that is.
        let from = asking.data().handles.person(&got.from);
        assert_eq!(
            (&from.conversation[..], &from.name[..]),
            ("word-of-ada", "Ada")
        );

        let (mut app, asked) = app(true, json!({"status": "ok", "data": null}));
        for reply in [Reply::Done(b"e5".to_vec()), Reply::Failed("no".into())] {
            call!(app, answer("may-answer", CHESS.into(), "7".into(), reply)).unwrap();
        }
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0]["body"]["reply"], json!({"done": "ZTU="}));
        assert_eq!(asked[1]["body"]["reply"], json!({"failed": "no"}));
    }

    /// Whoever cannot read an answer does not know whether it was done.
    #[tokio::test]
    async fn an_answer_that_is_none_is_no_no() {
        let refusal = |code: &str| json!({"status": "error", "code": code, "message": "why"});
        type Is = fn(&V2BusError) -> bool;
        let cases: [(Value, Is); 6] = [
            (refusal("timeout"), |it| {
                matches!(it, V2BusError::Timeout(_))
            }),
            (refusal("unavailable"), |it| {
                matches!(it, V2BusError::Unavailable(_))
            }),
            (refusal("denied"), |it| matches!(it, V2BusError::Denied(_))),
            (refusal("not_found"), |it| {
                matches!(it, V2BusError::NotFound(_))
            }),
            (json!({"status": "ok", "data": {}}), |it| {
                matches!(it, V2BusError::Timeout(_))
            }),
            (json!({"status": "ok", "data": {"done": "%"}}), |it| {
                matches!(it, V2BusError::Timeout(_))
            }),
        ];
        for (answer, is) in cases {
            let (mut app, _) = app(true, answer.clone());
            let ask = call!(app, ask("may-ask", "x", CHESS.into(), "o".into(), vec![]));
            assert!(ask.as_ref().is_err_and(is), "{answer}: {ask:?}");
            let next = call!(app, next("may-answer", CHESS.into()));
            assert!(next.as_ref().is_err_and(is), "{answer}: {next:?}");
        }
    }

    #[tokio::test]
    async fn only_an_app_that_names_the_package_reaches_another_person() {
        let (mut app, asked) = app(false, json!({"status": "ok", "data": {"done": ""}}));
        let refused = call!(app, next("may-answer", CHESS.into()));
        assert!(matches!(refused, Err(V2BusError::Denied(why)) if why == OWN_INTERFACE));
        assert!(asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn what_is_too_long_does_not_leave_the_app() {
        let (mut app, asked) = app(true, json!({"status": "ok", "data": {"done": ""}}));
        let long = vec![0; MOST + 1];
        let ask = call!(
            app,
            ask("may-ask", "x", CHESS.into(), "o".into(), long.clone())
        );
        assert!(matches!(ask, Err(V2BusError::Invalid(_))));
        for reply in [Reply::Done(long), Reply::Failed("x".repeat(MOST_WORDS + 1))] {
            let answer = call!(app, answer("may-answer", CHESS.into(), "7".into(), reply));
            assert!(matches!(answer, Err(V2BusError::Invalid(_))));
        }
        assert!(asked.lock().unwrap().is_empty());
    }
}
