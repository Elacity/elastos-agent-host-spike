//! Each limit and each refusal of the larger screen, on Home's side.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::*;

mod library;
mod pages;

/// A person who allowed what is in the set, and files that can be read.
#[derive(Default)]
struct Allowed {
    rights: Mutex<HashSet<(String, String)>>,
    files: Mutex<HashSet<String>>,
    /// The person takes this right back while a file is read.
    ends_with_a_read: Mutex<Option<(String, String)>>,
}

impl Allowed {
    fn allow(&self, service: Service, action: &str) {
        let right = (service.resource(), action.to_string());
        self.rights.lock().unwrap().insert(right);
    }
}

impl Rights for Allowed {
    fn allows(&self, resource: &str, action: &str) -> bool {
        let right = (resource.to_string(), action.to_string());
        self.rights.lock().unwrap().contains(&right)
    }

    fn reads(&self, grant: &str) -> bool {
        self.files.lock().unwrap().contains(grant)
    }

    fn read<'a>(&'a self, grant: &'a str, from: u64, max: u32) -> Later<'a, FilePart> {
        Box::pin(async move {
            if !self.reads(grant) {
                return Err(Refused::denied("not yours"));
            }
            if let Some(right) = self.ends_with_a_read.lock().unwrap().take() {
                self.rights.lock().unwrap().remove(&right);
            }
            let all = b"0123456789";
            let start = (from as usize).min(all.len());
            let end = (start + max as usize).min(all.len());
            Ok(FilePart {
                bytes: all[start..end].to_vec(),
                revision: Some("r1".into()),
            })
        })
    }

    fn invoke<'a>(
        &'a self,
        resource: String,
        _: String,
        _: Option<String>,
        body: Vec<u8>,
        limit: Duration,
    ) -> Later<'a, Vec<u8>> {
        Box::pin(async move {
            assert_eq!(limit, Duration::from_secs(TASK_SECONDS));
            if resource == "localhost://slow" {
                std::future::pending::<()>().await;
            }
            if resource == "localhost://minutes" {
                tokio::time::sleep(Duration::from_secs(600)).await;
            }
            Ok(body)
        })
    }
}

/// A Home that answers with what it was asked, and keeps files by their name.
#[derive(Default)]
struct Kept {
    files: Mutex<Vec<(Destination, Vec<u8>)>>,
    asked: AtomicUsize,
    /// In whose pages the person did something, as Home hears of it.
    used_in: Mutex<Vec<String>>,
    /// What Home knows of the sign-in in whose window it asks.
    sign_in: Mutex<SignIn>,
    /// What happens while Home does the next thing.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum SignIn {
    #[default]
    Stands,
    NobodyKnows,
    /// One look met a record that was being written.
    LooksEnded,
    Ended,
}

/// Whether this names a file that somebody shared.
fn is_shared(params: &[u8]) -> bool {
    let asked: serde_json::Value = serde_json::from_slice(params).unwrap();
    asked["id"] == "elastos://shared"
}

/// A folder that Library packed: more than one file may be.
const FOLDER: u64 = 6 * MAX_FILE;

/// A file so large that a test only counts it.
struct Counted(u64);

impl Spool for Counted {
    fn write(&mut self, from: u64, part: &[u8]) -> Answered {
        assert_eq!(from, self.0);
        self.0 += part.len() as u64;
        Ok(())
    }

    fn read(&mut self, _: u64, max: usize) -> Answered<Vec<u8>> {
        Ok(vec![0; max])
    }
}

impl ScreenHome for Kept {
    fn spool<'a>(&'a self, _: &'a Who, size: u64) -> Later<'a, Box<dyn Spool>> {
        Box::pin(async move {
            Ok(match size {
                MAX_FILE.. => Box::new(Counted(0)) as Box<dyn Spool>,
                _ => Box::new(InMemory::default()),
            })
        })
    }

    fn question<'a>(
        &'a self,
        who: &'a Who,
        service: Service,
        operation: &'a str,
        _: &'a [u8],
    ) -> Later<'a, Question> {
        let title = format!("{} {operation}?", service.name());
        let noted = json!({ "revision": "then" });
        let noted = (operation == "empty-trash").then(|| noted.as_object().unwrap().clone());
        Box::pin(async {
            Ok(Question {
                title,
                text: String::new(),
                yes: "Yes".into(),
                danger: true,
                passkey: None,
                request: None,
                noted,
                sign_in: who.sign_in.clone().or(Some("desk".into())),
            })
        })
    }

    fn used_in(&self, who: &Who, sign_in: &str) {
        assert!(!who.run.is_empty());
        self.used_in.lock().unwrap().push(sign_in.to_owned());
    }

    fn sign_in_ended<'a>(&'a self, sign_in: &'a str) -> Later<'a, bool> {
        assert_eq!(sign_in, "desk");
        let mut kept = self.sign_in.lock().unwrap();
        let known = *kept;
        if known == SignIn::LooksEnded {
            *kept = SignIn::Stands;
        }
        Box::pin(async move {
            match known {
                SignIn::NobodyKnows => Err(Refused::unavailable("no record")),
                _ => Ok(matches!(known, SignIn::LooksEnded | SignIn::Ended)),
            }
        })
    }

    fn ask<'a>(
        &'a self,
        who: &'a Who,
        service: Service,
        operation: &'a str,
        params: Vec<u8>,
        consent: Option<serde_json::Value>,
        said: Said,
    ) -> Later<'a, Vec<u8>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let Some(meanwhile) = self.meanwhile.lock().unwrap().take() {
            meanwhile();
        }
        Box::pin(async move {
            match operation {
                "refresh" => {
                    tokio::time::sleep(Duration::from_secs(3_600)).await;
                }
                "ask" => {
                    for word in ["one ", "two ", "three"] {
                        said(word.as_bytes());
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    return Ok(Vec::new());
                }
                // A model that breaks off, for the reason in the question.
                "follow" => {
                    said(b"one two ");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    return Err(match serde_json::from_slice(&params).unwrap() {
                        serde_json::Value::Object(no) if no.contains_key("denied") => {
                            Refused::denied("Home was locked")
                        }
                        _ => Refused::unavailable("the model is gone"),
                    });
                }
                "open" | "pack" if operation == "pack" || is_shared(&params) => {
                    let asked: serde_json::Value = serde_json::from_slice(&params).unwrap();
                    let (pack, size) = match asked["ids"][0].as_str() {
                        Some("half") => ("pack-1", 11),
                        Some("large") => ("large", MAX_FILE),
                        Some("folder") => ("folder", FOLDER),
                        Some("more") => ("folder", MAX_DEVICE_FILE + 1),
                        _ => ("pack-1", 10),
                    };
                    return Ok(json!({ "pack": pack, "name": "Two.zip", "size": size,
                                      "media_type": "application/zip" })
                    .to_string()
                    .into_bytes());
                }
                "open" => {
                    let asked: serde_json::Value = serde_json::from_slice(&params).unwrap();
                    let grant = asked["id"].as_str().unwrap_or("shared-file:1");
                    return Ok(json!({
                        "file": { "grant": grant, "name": "a.txt", "size": 10,
                                  "media_type": "text/plain", "may_change": true },
                        "resource": "localhost://Users/me/secret/a.txt",
                    })
                    .to_string()
                    .into_bytes());
                }
                _ => {}
            }
            let params: serde_json::Value = serde_json::from_slice(&params).unwrap();
            if operation == "look" && params["id"] == "localhost://Documents/unseen" {
                return Err(Refused::unavailable("one moment"));
            }
            let mut did =
                json!({ "did": [service.name(), operation], "with": params, "consent": consent });
            if let Some(sign_in) = &who.sign_in {
                did["under"] = json!(sign_in);
            }
            Ok(did.to_string().into_bytes())
        })
    }

    fn keep<'a>(
        &'a self,
        _: &'a Who,
        file: &'a NewFile,
        destination: &'a Destination,
        spool: &'a mut dyn Spool,
    ) -> Later<'a, Option<String>> {
        Box::pin(async move {
            if let Destination::New(place) = destination {
                if place.name == "taken" && !place.replace {
                    return Err(Refused::conflict("there is a file of this name"));
                }
                if place.name == "slow" {
                    std::future::pending::<()>().await;
                }
            }
            let bytes = spool.read(0, file.size as usize)?;
            self.files
                .lock()
                .unwrap()
                .push((destination.clone(), bytes));
            Ok(Some("r2".into()))
        })
    }

    fn packed<'a>(&'a self, _: &'a Who, pack: &'a str, from: u64) -> Later<'a, Vec<u8>> {
        let size = [("large", MAX_FILE), ("folder", FOLDER)];
        if let Some((_, size)) = size.into_iter().find(|(name, _)| *name == pack) {
            let part = (size - from).min(MAX_PART as u64) as usize;
            return Box::pin(async move { Ok(vec![0; part]) });
        }
        assert_eq!(pack, "pack-1");
        let left = &b"0123456789"[from as usize..];
        Box::pin(async move { Ok(left[..left.len().min(4)].to_vec()) })
    }
}

struct Desk {
    screen: Arc<AppScreen>,
    allowed: Arc<Allowed>,
    rights: Arc<dyn Rights>,
    home: Arc<Kept>,
}

fn desk() -> Desk {
    let who = Who {
        person: Some("person:me".into()),
        run: "run-1".into(),
        sign_in: None,
    };
    let home = Arc::new(Kept::default());
    let allowed = Arc::new(Allowed::default());
    Desk {
        screen: AppScreen::new(who, home.clone()),
        rights: allowed.clone(),
        allowed,
        home,
    }
}

impl Desk {
    async fn call(&self, call: Call) -> Answered<Reply> {
        self.send(call, b"").await
    }

    async fn send(&self, call: Call, bytes: &[u8]) -> Answered<Reply> {
        let answer = self.screen.call(&self.rights, call, bytes.to_vec()).await;
        answer.map(|(reply, _)| reply)
    }

    async fn bytes(&self, call: Call, bytes: &[u8]) -> Answered<Vec<u8>> {
        let answer = self.screen.call(&self.rights, call, bytes.to_vec()).await;
        answer.map(|(_, bytes)| bytes)
    }

    async fn number(&self, call: Call, bytes: &[u8]) -> u64 {
        match self.send(call, bytes).await.unwrap() {
            Reply::Number(number) => number,
            other => panic!("{other:?}"),
        }
    }

    async fn present(&self, elements: Vec<Element>) -> u64 {
        self.number(
            Call::Present {
                window: 0,
                elements,
            },
            b"",
        )
        .await
    }

    /// What the app hears, with the screen on which each was made.
    async fn seen_events(&self) -> Vec<(u64, Event)> {
        match self.call(Call::NextEvents { wait_ms: 0 }).await.unwrap() {
            Reply::Seen(events) => events,
            other => panic!("{other:?}"),
        }
    }

    /// The same, until nothing waits any more: presses come one by one.
    async fn all_events(&self) -> Vec<Event> {
        let mut all = Vec::new();
        loop {
            match self.events().await {
                next if next.is_empty() => return all,
                next => all.extend(next),
            }
        }
    }

    async fn all_heard(&self) -> Vec<Happening> {
        let all = self.all_events().await.into_iter();
        all.map(|event| event.what).collect()
    }

    async fn events(&self) -> Vec<Event> {
        let events = self.seen_events().await.into_iter();
        events.map(|(_, event)| event).collect()
    }

    async fn heard(&self) -> Vec<Happening> {
        self.events()
            .await
            .into_iter()
            .map(|event| event.what)
            .collect()
    }

    /// What the person's page has drawn: all that is there.
    fn seen(&self) -> u64 {
        self.screen.inner().revision
    }

    fn does(&self, what: Happening) -> Answered<serde_json::Value> {
        // Their page has drawn what is there.
        let seen = self.seen();
        let says = vec![PageSays::Did {
            window: 0,
            seen,
            what,
        }];
        self.screen.hear(says).remove(0)
    }

    async fn look(&self, after: u64) -> serde_json::Value {
        self.screen.look(after, Duration::ZERO).await.unwrap()
    }

    /// A press of the button `go`, as the app hears of it.
    async fn press(&self) -> u64 {
        self.does(Happening::Pressed("go".into())).unwrap();
        self.events().await.pop().unwrap().press.unwrap()
    }
}

fn element(id: &str, body: Body) -> Element {
    Element {
        id: id.into(),
        parent: None,
        shown_on: ShownOn::EveryWidth,
        body,
    }
}

fn words(text: &str) -> Body {
    Body::Text(Text {
        role: TextRole::Paragraph,
        spans: vec![Span::plain(text)],
    })
}

fn go() -> Element {
    let button = Button {
        label: "Go".into(),
        icon: None,
        look: Look::Plain,
        enabled: true,
        menu: None,
        copies: None,
        badge: None,
    };
    element("go", Body::Button(button))
}

fn list(version: u64, total: u32) -> Rows {
    Rows {
        label: "Files".into(),
        look: RowsLook::List,
        columns: vec![],
        version,
        total,
        choose: Choose::One,
        chosen: vec![],
        sort: None,
        opens: true,
        drags: false,
        accepts: Drops::default(),
        menu: None,
        empty: String::new(),
        show: None,
    }
}

fn rows(first: u32, count: u32) -> Vec<Row> {
    let row = |place: u32| Row {
        key: format!("k{place}"),
        cells: vec![vec![Span::plain(format!("row {place}"))]],
        enabled: true,
        ..Row::default()
    };
    (first..first + count).map(row).collect()
}

fn part(version: u64, first: u32, rows: Vec<Row>) -> Call {
    let part = RowsPart {
        id: "list".into(),
        version,
        first,
        rows,
    };
    Call::PutRows { window: 0, part }
}

fn image(grant: &str) -> Element {
    let image = Image {
        source: Picture::File(grant.into()),
        alt: "A cat".into(),
        size: Size::Medium,
    };
    element("cat", Body::Image(image))
}

fn editor() -> Element {
    let editor = Editor {
        label: "Text".into(),
        read_only: false,
        wraps: true,
        fixed_width: false,
    };
    element("text", Body::Editor(editor))
}

fn file_button(may_change: bool) -> Element {
    let button = FileButton {
        label: "Choose".into(),
        icon: None,
        pick: Pick::ManyFiles,
        accepts: vec!["text/*".into(), ".zip".into()],
        may_change,
        enabled: true,
    };
    element("files", Body::FileButton(button))
}

fn why<T: std::fmt::Debug>(answer: Answered<T>) -> Why {
    answer.unwrap_err().why
}

#[tokio::test]
async fn a_page_hears_only_of_what_changed() {
    let desk = desk();
    let first = desk
        .present(vec![element("a", words("one")), element("b", words("two"))])
        .await;
    let view = desk.look(0).await;
    assert_eq!(view["windows"][0]["order"], json!(["a", "b"]));
    assert_eq!(view["windows"][0]["elements"].as_array().unwrap().len(), 2);

    let edits = vec![Edit::Put(element("b", words("three")))];
    let second = desk.number(Call::Change { window: 0, edits }, b"").await;
    assert!(second > first);
    let view = desk.look(first).await;
    assert_eq!(view["windows"][0].get("order"), None);
    assert_eq!(view["windows"][0]["elements"][0]["id"], "b");
    assert_eq!(view["windows"][0]["elements"].as_array().unwrap().len(), 1);

    // The same screen again is nothing new.
    let same = desk
        .present(vec![
            element("a", words("one")),
            element("b", words("three")),
        ])
        .await;
    assert_eq!(same, second);
}

#[tokio::test]
async fn a_refused_screen_leaves_the_one_before() {
    let desk = desk();
    let shown = desk.present(vec![element("a", words("one"))]).await;
    let bad = vec![element("a", words("x")), element("a", words("y"))];
    let call = Call::Present {
        window: 0,
        elements: bad,
    };
    assert_eq!(why(desk.call(call).await), Why::Invalid);
    let edits = vec![
        Edit::Put(element("b", words("new"))),
        Edit::Remove("gone".into()),
    ];
    assert_eq!(
        why(desk.call(Call::Change { window: 0, edits }).await),
        Why::Invalid
    );
    let view = desk.look(0).await;
    assert_eq!(view["revision"], shown);
    assert_eq!(view["windows"][0]["order"], json!(["a"]));
    let gone = Call::Present {
        window: 5,
        elements: vec![],
    };
    assert_eq!(why(desk.call(gone).await), Why::NotFound);
}

#[tokio::test]
async fn a_window_gets_its_own_copy_and_save_even_when_another_looks_first() {
    let desk = desk();
    let open = Call::OpenWindow {
        window: WindowSpec {
            title: "More".into(),
            width: WindowWidth::Medium,
        },
    };
    assert_eq!(desk.number(open, b"").await, 1);
    desk.call(Call::Present {
        window: 1,
        elements: vec![go()],
    })
    .await
    .unwrap();
    let press = || PageSays::Did {
        window: 1,
        seen: desk.seen(),
        what: Happening::Pressed("go".into()),
    };
    for answer in desk.screen.hear(vec![press(), press()]) {
        answer.unwrap();
    }
    // The presses come one by one.
    let mut events = desk.all_events().await;
    let copy = Call::Copy {
        press: events.remove(0).press.unwrap(),
    };
    desk.send(copy, b"first").await.unwrap();
    let start = Call::StartSave {
        press: events.remove(0).press,
        file: save(Target::Library, 3),
    };
    let number = desk.number(start, b"").await;
    let first = desk.look(0).await;
    assert_eq!(first["notices"], json!([]));
    let after = first["revision"].as_u64().unwrap();
    assert_eq!(desk.look(after).await["notices"], json!([]));
    let other = desk
        .screen
        .look_window(1, 0, Duration::ZERO, None)
        .await
        .unwrap();
    assert_eq!(other["notices"][0], json!({ "copy": "first" }));
    assert_eq!(other["notices"][1]["place"]["save"], number);
    let again = desk
        .screen
        .look_window(1, after, Duration::ZERO, None)
        .await
        .unwrap();
    assert_eq!(again["notices"], json!([]));
    // Closing the chooser's window leaves a way to finish the save.
    let closed = PageSays::Did {
        window: 1,
        seen: 0,
        what: Happening::WindowClosed,
    };
    desk.screen.hear(vec![closed]).remove(0).unwrap();
    let back = desk.look(after).await;
    assert_eq!(back["notices"].as_array().unwrap().len(), 1);
    assert_eq!(back["notices"][0]["place"]["save"], number);
}

#[tokio::test]
async fn an_app_has_eight_windows_and_the_first_stays() {
    let desk = desk();
    let open = || Call::OpenWindow {
        window: WindowSpec {
            title: "More".into(),
            width: WindowWidth::Medium,
        },
    };
    for id in 1..MAX_WINDOWS as u64 {
        assert_eq!(desk.number(open(), b"").await, id);
    }
    assert_eq!(why(desk.call(open()).await), Why::Invalid);
    // The first one is the desktop's: Home's page closes it, and until then it
    // is there with everything on it.
    desk.call(Call::CloseWindow { window: 0 }).await.unwrap();
    let view = desk.look(0).await;
    assert_eq!(view["notices"], json!([{ "close": true }]));
    assert_eq!(view["windows"][0]["id"], 0);
    desk.call(Call::CloseWindow { window: 3 }).await.unwrap();
    assert_eq!(
        why(desk.call(Call::CloseWindow { window: 3 }).await),
        Why::NotFound
    );
    assert_eq!(desk.number(open(), b"").await, MAX_WINDOWS as u64);
    let closed = PageSays::Did {
        window: 4,
        seen: 0,
        what: Happening::WindowClosed,
    };
    desk.screen.hear(vec![closed]).remove(0).unwrap();
    let event = desk.events().await.remove(0);
    assert_eq!((event.window, event.what), (4, Happening::WindowClosed));
}

#[tokio::test]
async fn a_picture_needs_a_file_this_app_may_read_and_goes_with_its_grant() {
    let desk = desk();
    let call = || Call::Present {
        window: 0,
        elements: vec![image("g1")],
    };
    assert_eq!(why(desk.call(call()).await), Why::Denied);
    desk.allowed.files.lock().unwrap().insert("g1".into());
    desk.call(call()).await.unwrap();
    let picture = Picture::File("g1".into());
    assert!(desk.screen.shows_picture(&picture));
    let before = desk.look(0).await["revision"].as_u64().unwrap();
    desk.screen.grant_ended("g1", true);
    assert!(!desk.screen.shows_picture(&picture));
    let view = desk.look(before).await;
    let source = &view["windows"][0]["elements"][0]["body"]["image"]["source"];
    assert_eq!(*source, json!({ "own": "" }));
}

#[tokio::test]
async fn rows_come_when_they_are_wanted_and_belong_to_one_version() {
    let desk = desk();
    desk.present(vec![element("list", Body::Rows(list(1, 500)))])
        .await;
    let wanted =
        |version, first, count| Happening::RowsWanted("list".into(), version, first, count);
    desk.does(wanted(1, 0, 60)).unwrap();
    assert_eq!(desk.heard().await, [wanted(1, 0, 60)]);
    desk.call(part(1, 0, rows(0, 40))).await.unwrap();
    // Only what is missing is asked for, and what Home has goes out again.
    let before = desk.look(0).await["revision"].as_u64().unwrap();
    desk.does(wanted(1, 20, 60)).unwrap();
    assert_eq!(desk.heard().await, [wanted(1, 40, 40)]);
    let view = desk.look(before).await;
    let again = view["windows"][0]["rows"]["list"]["rows"]
        .as_array()
        .unwrap();
    assert_eq!((again.len(), &again[0][0]), (20, &json!(20)));
    // Never more than a part, and never past the end.
    desk.does(wanted(1, 300, 9_999)).unwrap();
    assert_eq!(desk.heard().await, [wanted(1, 300, 200)]);
    assert_eq!(why(desk.does(wanted(1, 500, 1))), Why::Conflict);
    assert_eq!(why(desk.does(wanted(2, 0, 1))), Why::Conflict);

    assert_eq!(
        why(desk.call(part(1, 480, rows(480, 30))).await),
        Why::Invalid
    );
    // Rows of another version are dropped without a word.
    desk.call(part(7, 0, rows(0, 1))).await.unwrap();
    desk.present(vec![element("list", Body::Rows(list(2, 500)))])
        .await;
    let view = desk.look(0).await;
    assert_eq!(view["windows"][0]["rows"], json!({}));
    // More rows at the end keep the ones that are here.
    desk.call(part(2, 0, rows(0, 5))).await.unwrap();
    desk.present(vec![element("list", Body::Rows(list(2, 501)))])
        .await;
    let view = desk.look(0).await;
    let kept = view["windows"][0]["rows"]["list"]["rows"]
        .as_array()
        .unwrap();
    assert_eq!(kept.len(), 5);
}

/// A desk whose list has just got a new version. The person still reads the rows
/// of the one before: `row 0` to `row 4`.
async fn between_two_versions() -> Desk {
    let desk = desk();
    let show = |version, total| vec![element("list", Body::Rows(list(version, total)))];
    desk.present(show(1, 5)).await;
    desk.call(part(1, 0, rows(0, 5))).await.unwrap();
    desk.present(show(2, 4)).await;
    desk
}

fn opens(key: &str) -> Happening {
    Happening::RowOpened("list".into(), key.into())
}

#[tokio::test]
async fn a_press_on_a_row_waits_for_the_new_rows_of_its_list() {
    let desk = between_two_versions().await;
    desk.does(opens("k2")).unwrap();
    // The list moves on once more before its rows are here.
    desk.present(vec![element("list", Body::Rows(list(3, 4)))])
        .await;
    assert_eq!(desk.heard().await, []);
    // The row stands at another place now, and is the same.
    desk.call(part(3, 0, rows(1, 4))).await.unwrap();
    assert_eq!(desk.heard().await, [opens("k2")]);
    // It went once.
    desk.call(part(3, 0, rows(1, 4))).await.unwrap();
    assert_eq!(desk.heard().await, []);
}

#[tokio::test]
async fn a_press_never_goes_to_another_row_than_the_person_read() {
    // The same key is another file now.
    let desk = between_two_versions().await;
    desk.does(opens("k2")).unwrap();
    let mut other = rows(0, 4);
    other[2].cells = vec![vec![Span::plain("another one")]];
    desk.call(part(2, 0, other)).await.unwrap();
    assert_eq!(desk.heard().await, []);
    // The row is gone.
    let desk = between_two_versions().await;
    desk.does(opens("k4")).unwrap();
    desk.call(part(2, 0, rows(0, 4))).await.unwrap();
    assert_eq!(desk.heard().await, []);
    // With the new rows here, an old one is no longer on the screen.
    assert_eq!(why(desk.does(opens("k4"))), Why::Conflict);
    // Nobody ever read this one, and nothing stands in an empty list.
    let desk = between_two_versions().await;
    assert_eq!(why(desk.does(opens("k9"))), Why::Conflict);
    desk.present(vec![element("list", Body::Rows(list(3, 0)))])
        .await;
    assert_eq!(why(desk.does(opens("k2"))), Why::Conflict);
}

/// The person pressed, the list became empty, and the row comes back later. By
/// then nobody waits for it any more.
#[tokio::test]
async fn a_press_that_waits_is_over_when_its_row_leaves_the_screen() {
    let desk = between_two_versions().await;
    let show = |version, total| vec![element("list", Body::Rows(list(version, total)))];
    desk.does(opens("k2")).unwrap();
    desk.present(show(3, 0)).await;
    desk.present(show(4, 5)).await;
    desk.call(part(4, 0, rows(0, 5))).await.unwrap();
    assert_eq!(desk.heard().await, []);
    // The same when the whole list goes and comes again.
    let desk = between_two_versions().await;
    desk.does(opens("k2")).unwrap();
    desk.present(vec![go()]).await;
    desk.present(show(4, 5)).await;
    desk.call(part(4, 0, rows(0, 5))).await.unwrap();
    assert_eq!(desk.heard().await, []);
}

/// The words of the row are the same, and its button does something else now.
#[tokio::test]
async fn a_press_that_waits_belongs_to_the_screen_that_the_person_saw() {
    let with = |label: &str| {
        let mut rows = rows(0, 4);
        rows[2].buttons = vec![RowButton {
            id: "act".into(),
            label: label.into(),
            icon: None,
        }];
        rows
    };
    let press = Happening::RowPressed("list".into(), "k2".into(), "act".into());
    for (then, heard) in [("Keep", vec![press.clone()]), ("Delete", vec![])] {
        let desk = desk();
        let show = |version| vec![element("list", Body::Rows(list(version, 4)))];
        desk.present(show(1)).await;
        desk.call(part(1, 0, with("Keep"))).await.unwrap();
        let seen = desk.seen();
        desk.present(show(2)).await;
        desk.did_on(seen, press.clone()).unwrap();
        desk.call(part(2, 0, with(then))).await.unwrap();
        assert_eq!(desk.heard().await, heard, "{then}");
    }
}

#[tokio::test]
async fn of_two_presses_that_wait_the_last_one_counts() {
    let desk = between_two_versions().await;
    desk.does(opens("k1")).unwrap();
    desk.does(opens("k2")).unwrap();
    desk.call(part(2, 0, rows(0, 4))).await.unwrap();
    assert_eq!(desk.heard().await, [opens("k2")]);
    // So does another press that needs no row.
    let desk = between_two_versions().await;
    let show = |version| vec![element("list", Body::Rows(list(version, 4))), go()];
    desk.present(show(2)).await;
    desk.does(opens("k1")).unwrap();
    desk.press().await;
    desk.call(part(2, 0, rows(0, 4))).await.unwrap();
    assert_eq!(desk.heard().await, []);
}

#[tokio::test]
async fn home_keeps_2000_rows_and_lets_the_farthest_go() {
    let desk = desk();
    desk.present(vec![element("list", Body::Rows(list(1, 10_000)))])
        .await;
    for first in (0..2_400).step_by(200) {
        let wanted = Happening::RowsWanted("list".into(), 1, first, 200);
        desk.does(wanted).unwrap();
        desk.call(part(1, first, rows(first, 200))).await.unwrap();
    }
    let view = desk.look(0).await;
    let kept = view["windows"][0]["rows"]["list"]["rows"]
        .as_array()
        .unwrap();
    assert_eq!(kept.len(), MAX_KEPT_ROWS);
    assert_eq!(kept[0][0], 400);
}

#[tokio::test]
async fn a_row_of_a_table_has_one_cell_for_each_column() {
    let desk = desk();
    let mut table = list(1, 5);
    table.look = RowsLook::Table;
    table.columns = ["name", "size"]
        .map(|key| Column {
            key: key.into(),
            label: key.into(),
            width: ColumnWidth::Medium,
            sorts: false,
            at_end: false,
            on_phone: false,
        })
        .to_vec();
    desk.present(vec![element("list", Body::Rows(table))]).await;
    assert_eq!(why(desk.call(part(1, 0, rows(0, 1))).await), Why::Invalid);
}

#[tokio::test]
async fn a_person_who_writes_is_never_overwritten_and_loses_nothing() {
    let desk = desk();
    desk.present(vec![editor()]).await;
    let write = |seen, from, to| Call::WriteText {
        window: 0,
        id: "text".into(),
        seen,
        from,
        to,
    };
    assert_eq!(desk.number(write(0, 0, 0), b"Hello world").await, 1);
    let wrote = |seen, from, to, text: &str| {
        let says = PageSays::Wrote {
            window: 0,
            id: "text".into(),
            seen,
            from,
            to,
            text: text.into(),
            edit: None,
        };
        desk.screen.hear(vec![says]).remove(0)
    };
    assert_eq!(wrote(1, 11, 11, "!").unwrap(), json!({ "revision": 2 }));
    assert_eq!(desk.heard().await, [Happening::Edited("text".into(), 2)]);
    // The app has not seen that yet.
    assert_eq!(why(desk.send(write(1, 0, 5), b"Bye").await), Why::Conflict);
    assert_eq!(desk.number(write(2, 0, 5), b"Bye bye").await, 3);
    // The person wrote at the end of a text that began differently meanwhile.
    let answer = wrote(2, 12, 12, " :)").unwrap();
    assert_eq!(
        answer,
        json!({ "revision": 4, "text": "Bye bye world! :)" })
    );
    let read = Call::ReadText {
        window: 0,
        id: "text".into(),
        from: 8,
        max: 5,
    };
    let Reply::Text(read) = desk.call(read).await.unwrap() else {
        panic!("a text");
    };
    assert_eq!(
        (read.revision, read.total, read.text.as_str()),
        (4, 17, "world")
    );
    // A page that is too far behind gets the text and does it again.
    let behind = wrote(99, 0, 0, "x").unwrap();
    assert_eq!(behind["again"]["text"], "Bye bye world! :)");
    assert_eq!(why(wrote(4, 0, 99, "x")), Why::Invalid);
    // A place far outside the text is none, also in the text of before.
    for far in [u32::MAX - 1, u32::MAX] {
        assert_eq!(why(wrote(2, far, far, "x")), Why::Invalid);
        assert_eq!(why(wrote(2, 0, far, "x")), Why::Invalid);
    }
    assert_eq!(wrote(4, 17, 17, "!").unwrap(), json!({ "revision": 5 }));
}

#[tokio::test]
async fn a_lost_write_reply_does_not_apply_the_same_change_twice() {
    let desk = desk();
    desk.present(vec![editor()]).await;
    let wrote = |seen, from, to, text: &str, edit: &str| {
        let says = PageSays::Wrote {
            window: 0,
            id: "text".into(),
            seen,
            from,
            to,
            text: text.into(),
            edit: Some(edit.into()),
        };
        desk.screen.hear(vec![says]).remove(0)
    };
    assert_eq!(
        wrote(0, 0, 0, "Hi", "edit-1").unwrap(),
        json!({ "revision": 1 })
    );
    assert_eq!(desk.heard().await, [Happening::Edited("text".into(), 1)]);
    assert_eq!(
        wrote(1, 2, 2, "!", "edit-2").unwrap(),
        json!({ "revision": 2 })
    );
    assert_eq!(desk.heard().await, [Happening::Edited("text".into(), 2)]);
    // The page never heard that answer, so it sends the same change again.
    let again = wrote(1, 2, 2, "!", "edit-2").unwrap();
    assert_eq!(again, json!({ "revision": 2 }));
    assert_eq!(desk.heard().await, []);
    let read = Call::ReadText {
        window: 0,
        id: "text".into(),
        from: 0,
        max: 16,
    };
    let Reply::Text(read) = desk.call(read).await.unwrap() else {
        panic!("a text");
    };
    assert_eq!(read.text.as_str(), "Hi!", "{again}");
    assert_eq!(read.revision, 2);
    // If the app also edited before the retry arrives, the retry reconciles with current text.
    let app_write = Call::WriteText {
        window: 0,
        id: "text".into(),
        seen: 2,
        from: 0,
        to: 0,
    };
    assert_eq!(desk.number(app_write, b"Yo ").await, 3);
    assert_eq!(
        wrote(1, 2, 2, "!", "edit-2").unwrap(),
        json!({ "revision": 3, "text": "Yo Hi!" })
    );
}

#[tokio::test]
async fn a_text_has_at_most_one_mebibyte_and_whole_characters() {
    let desk = desk();
    desk.present(vec![editor()]).await;
    let mut seen = 0;
    let piece = "a".repeat(MAX_TEXT_PART);
    let write = |seen, at: usize| Call::WriteText {
        window: 0,
        id: "text".into(),
        seen,
        from: at as u32,
        to: at as u32,
    };
    for turn in 0..4 {
        let call = write(seen, turn * MAX_TEXT_PART);
        seen = desk.number(call, piece.as_bytes()).await;
    }
    assert_eq!(
        why(desk.send(write(seen, MAX_TEXT), b"b").await),
        Why::Invalid
    );
    let long = "a".repeat(MAX_TEXT_PART + 1);
    assert_eq!(
        why(desk.send(write(seen, 0), long.as_bytes()).await),
        Why::Invalid
    );
    assert_eq!(why(desk.send(write(seen, 0), &[0xFF]).await), Why::Invalid);
    let marks = |seen, to| Call::MarkText {
        window: 0,
        id: "text".into(),
        seen,
        marks: vec![Mark {
            from: 0,
            to,
            tone: Tone::Bad,
        }],
    };
    desk.call(marks(seen, 5)).await.unwrap();
    assert_eq!(why(desk.call(marks(seen - 1, 5)).await), Why::Conflict);
    assert_eq!(why(desk.call(marks(seen, u32::MAX)).await), Why::Invalid);
}

#[tokio::test]
async fn an_input_fits_the_screen_of_now() {
    let desk = desk();
    let mut off = go();
    if let Body::Button(button) = &mut off.body {
        button.enabled = false;
    }
    desk.present(vec![off, element("list", Body::Rows(list(1, 2)))])
        .await;
    desk.call(part(1, 0, rows(0, 1))).await.unwrap();
    for late in [
        Happening::Pressed("go".into()),
        Happening::Pressed("gone".into()),
        Happening::RowOpened("list".into(), "k1".into()),
        Happening::RowPressed("list".into(), "k0".into(), "delete".into()),
        Happening::RowUnfolded("list".into(), "k0".into(), true),
        Happening::Sorted("list".into(), "name".into(), true),
        Happening::Toggled("go".into(), true),
        Happening::Confirmed("list".into()),
        Happening::Key(
            "list".into(),
            KeyPress {
                code: "KeyA".into(),
                text: "a".into(),
                down: true,
                repeated: false,
            },
        ),
    ] {
        assert_eq!(why(desk.does(late.clone())), Why::Conflict, "{late:?}");
    }
    // What only Home says, a page does not say.
    for own in [
        Happening::Ended(1, Ending::Cancelled),
        Happening::FilesChosen("go".into(), vec![]),
        Happening::ServiceChanged("inbox".into()),
    ] {
        assert_eq!(why(desk.does(own)), Why::Invalid);
    }
    let two = Happening::RowsChosen("list".into(), vec!["k0".into(), "k1".into()]);
    assert_eq!(why(desk.does(two)), Why::Invalid);
    desk.does(Happening::RowOpened("list".into(), "k0".into()))
        .unwrap();
    assert_eq!(
        desk.heard().await,
        [Happening::RowOpened("list".into(), "k0".into())]
    );
}

#[tokio::test(start_paused = true)]
async fn a_press_is_good_once_and_for_ten_seconds() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let press = desk.press().await;
    desk.send(Call::Copy { press }, b"text").await.unwrap();
    assert_eq!(
        why(desk.send(Call::Copy { press }, b"text").await),
        Why::Denied
    );
    assert_eq!(
        why(desk.send(Call::Copy { press: 77 }, b"text").await),
        Why::Denied
    );
    let press = desk.press().await;
    tokio::time::advance(Duration::from_secs(PRESS_SECONDS)).await;
    let late = desk.send(Call::Copy { press }, b"text").await.unwrap_err();
    assert_eq!(late.said, NEEDS_PRESS);
    let press = desk.press().await;
    let open = |app: &str| Call::OpenApp {
        press,
        app: app.into(),
    };
    let long = json!({ "a": "a".repeat(MAX_START) }).to_string();
    assert_eq!(
        why(desk.send(open("chat"), long.as_bytes()).await),
        Why::Invalid
    );
    assert_eq!(why(desk.send(open("chat"), b"[1]").await), Why::Invalid);
    desk.send(open("chat"), br#"{"to":"ada"}"#).await.unwrap();
    let view = desk.look(0).await;
    let notices = json!([
        { "copy": "text" },
        { "open_app": { "app": "chat", "start": { "to": "ada" } } },
    ]);
    assert_eq!(view["notices"], notices);
    // The page did these once it asks for what comes after.
    let revision = view["revision"].as_u64().unwrap();
    assert_eq!(desk.look(revision).await["notices"], json!([]));
    assert_eq!(
        why(desk
            .call(Call::Badge {
                count: MAX_BADGE + 1
            })
            .await),
        Why::Invalid
    );
    desk.call(Call::Badge { count: 3 }).await.unwrap();
    assert_eq!(desk.look(revision).await["badge"], 3);
}

#[tokio::test]
async fn the_newest_move_stands_for_the_others_and_no_press_is_lost() {
    let desk = desk();
    let surface = Surface {
        label: "Game".into(),
        width: 100,
        height: 100,
        inputs: Inputs::POINTER,
        sound: false,
        shows: None,
    };
    desk.present(vec![go(), element("game", Body::Surface(surface))])
        .await;
    let moved = |x| {
        let pointer = Pointer {
            kind: PointerKind::Move,
            x,
            y: 0,
            buttons: 0,
            wheel_x: 0,
            wheel_y: 0,
        };
        Happening::Pointer("game".into(), pointer)
    };
    for x in 0..90 {
        desk.does(moved(x)).unwrap();
    }
    desk.does(Happening::Pressed("go".into())).unwrap();
    desk.does(moved(95)).unwrap();
    let expected = [moved(89), Happening::Pressed("go".into()), moved(95)];
    assert_eq!(desk.all_heard().await, expected);
    assert_eq!(why(desk.does(moved(100))), Why::Conflict);

    for _ in 0..MAX_WAITING_EVENTS {
        desk.does(Happening::Pressed("go".into())).unwrap();
    }
    let full = desk.does(Happening::Pressed("go".into())).unwrap_err();
    assert_eq!((full.why, full.said.as_str()), (Why::Unavailable, BUSY));
    assert_eq!(desk.events().await.len(), 1);
    desk.does(Happening::Pressed("go".into())).unwrap();
    assert_eq!(desk.all_heard().await.len(), MAX_WAITING_EVENTS);
}

fn labelled(label: &str) -> Element {
    let mut button = go();
    if let Body::Button(it) = &mut button.body {
        it.label = label.into();
    }
    button
}

/// The person presses twice at once, and what comes of the first press changes
/// what the second one means. Home tells them, in the page where they pressed.
#[tokio::test]
async fn a_press_that_came_too_late_is_said_in_the_page_of_its_person() {
    let desk = desk();
    let late = json!([{ "late": true }]);
    let press = Happening::Pressed("go".into());
    let presses = |page: &str, seen| {
        let what = press.clone();
        let says = vec![PageSays::Did {
            window: 0,
            seen,
            what,
        }];
        desk.screen.hear_in(page, says).remove(0)
    };
    let notices = async |after: u64, page: &str| {
        let view = desk
            .screen
            .look_window(0, after, Duration::ZERO, Some(page));
        view.await.unwrap()["notices"].clone()
    };
    let one = std::slice::from_ref(&press);
    desk.present(vec![labelled("Next")]).await;
    let old = desk.seen();
    presses("phone", old).unwrap();
    presses("phone", old).unwrap();
    // The app hears the first one alone, and shows what came of it.
    assert_eq!(desk.heard().await, one);
    desk.present(vec![labelled("Delete")]).await;
    let before = desk.seen();
    assert_eq!(notices(old, "phone").await, json!([]));
    // Its page waits for news just then, and wakes for this.
    let mut news = desk.screen.revision.subscribe();
    news.borrow_and_update();
    assert_eq!(desk.heard().await, one, "the app drops it itself");
    assert!(news.has_changed().unwrap());
    assert_eq!(notices(before, "desk").await, json!([]));
    assert_eq!(notices(before, "phone").await, late);
    // One that comes to Home too late is told in the same way, and goes nowhere.
    let before = desk.seen();
    assert_eq!(why(presses("desk", old)), Why::Conflict);
    assert_eq!(notices(before, "desk").await, late);
    assert_eq!(desk.heard().await, []);
    // The next press of what stands there now is taken, and nothing is said.
    let before = desk.seen();
    presses("desk", before).unwrap();
    assert_eq!(desk.heard().await, one);
    assert_eq!(notices(before, "desk").await, json!([]));
}

/// The row that was pressed says something else by the time its turn comes. The
/// app knows nothing of that, so it does not hear the press, and the person does.
#[tokio::test(start_paused = true)]
async fn a_press_on_a_row_waits_and_ends_when_the_row_has_changed() {
    for changes in [true, false] {
        let desk = desk();
        let list = |version| element("list", Body::Rows(list(version, 3)));
        desk.present(vec![labelled("Next"), list(1)]).await;
        desk.call(part(1, 0, rows(0, 3))).await.unwrap();
        desk.does(Happening::Pressed("go".into())).unwrap();
        let row = Happening::RowOpened("list".into(), "k1".into());
        desk.does(row.clone()).unwrap();
        assert_eq!(desk.heard().await.len(), 1, "one press at a time");
        let before = desk.seen();
        if changes {
            let mut other = rows(0, 3);
            other[1].cells = rows(2, 1)[0].cells.clone();
            desk.present(vec![labelled("Next"), list(2)]).await;
            desk.call(part(2, 0, other)).await.unwrap();
        }
        // The app waits for what comes next, and the page for its news.
        let mut news = desk.screen.revision.subscribe();
        news.borrow_and_update();
        let wait = desk.call(Call::NextEvents { wait_ms: 5_000 });
        let Reply::Seen(heard) = wait.await.unwrap() else {
            panic!("no events");
        };
        let heard: Vec<_> = heard.into_iter().map(|(_, it)| it.what).collect();
        let notices = desk.look(before).await["notices"].clone();
        if changes {
            assert_eq!(heard, []);
            assert_eq!(notices, json!([{ "late": true }]));
            assert!(news.has_changed().unwrap());
            let mut inner = desk.screen.inner();
            assert!(inner.use_newest_press().is_ok(), "of the button");
            assert!(inner.use_newest_press().is_err(), "the row gives none");
        } else {
            assert_eq!(heard, [row]);
            assert_eq!(notices, json!([]));
        }
    }
}

/// A box that asks something else by now is not answered with the yes of before.
#[tokio::test]
async fn a_yes_that_waits_comes_alone_and_is_told_when_the_question_changed() {
    let ask = |title: &str| {
        let dialog = Dialog {
            title: title.into(),
            confirm: "Yes".into(),
            cancel: "No".into(),
            enabled: true,
            danger: false,
        };
        vec![labelled("Next"), element("sure", Body::Dialog(dialog))]
    };
    let desk = desk();
    desk.present(ask("Delete a.txt?")).await;
    let yes = || Happening::Confirmed("sure".into());
    let old = desk.seen();
    desk.did_on(old, yes()).unwrap();
    desk.did_on(old, yes()).unwrap();
    assert_eq!(desk.heard().await, [yes()], "one at a time");
    desk.present(ask("Delete b.txt?")).await;
    let before = desk.seen();
    desk.heard().await;
    let late = json!([{ "late": true }]);
    assert_eq!(desk.look(before).await["notices"], late);
    let before = desk.seen();
    assert_eq!(why(desk.did_on(old, yes())), Why::Conflict);
    assert_eq!(desk.look(before).await["notices"], late);
}

/// Home says it for what a person presses, sends or switches, and for nothing that
/// goes by itself. A control that has gone, as after a double click, is no news.
#[tokio::test]
async fn nothing_is_said_about_what_the_person_did_not_press() {
    let desk = desk();
    let notices = async |after| desk.look(after).await["notices"].clone();
    let field = |label: &str| {
        let field = Field {
            label: label.into(),
            kind: FieldKind::Line,
            value: String::new(),
            hint: String::new(),
            max_bytes: 200,
            enabled: true,
            required: false,
            problem: String::new(),
            tells: Tells::WhileTyping,
        };
        element("note", Body::Field(field))
    };
    desk.present(vec![
        labelled("Next"),
        field("Name"),
        element("list", Body::Rows(list(1, 3))),
    ])
    .await;
    desk.call(part(1, 0, rows(0, 3))).await.unwrap();
    let old = desk.seen();
    desk.present(vec![field("Code"), element("list", Body::Rows(list(1, 3)))])
        .await;
    let now = desk.seen();
    let typed = Happening::Typed("note".into(), "words".into());
    assert_eq!(why(desk.did_on(old, typed)), Why::Conflict);
    assert_eq!(
        why(desk.did_on(old, Happening::Pressed("go".into()))),
        Why::Conflict
    );
    desk.did_on(old, Happening::RowsChosen("list".into(), vec!["k1".into()]))
        .unwrap();
    desk.heard().await;
    assert_eq!(notices(now).await, json!([]));
}

#[tokio::test(start_paused = true)]
async fn next_events_waits_for_the_first_one() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let begun = Instant::now();
    let wait = desk.call(Call::NextEvents { wait_ms: 5_000 });
    assert_eq!(wait.await.unwrap(), Reply::Seen(vec![]));
    assert_eq!(begun.elapsed().as_secs(), 5);
    let wait = desk.call(Call::NextEvents { wait_ms: u32::MAX });
    let press = async {
        tokio::time::sleep(Duration::from_secs(7)).await;
        desk.does(Happening::Pressed("go".into())).unwrap();
    };
    let (heard, ()) = tokio::join!(wait, press);
    assert!(matches!(heard.unwrap(), Reply::Seen(events) if events.len() == 1));
    assert_eq!(begun.elapsed().as_secs(), 12);
}

fn png(side: u32) -> Vec<u8> {
    let mut file = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    file.extend(side.to_be_bytes());
    file.extend(side.to_be_bytes());
    file.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    file.extend(b"\0\0\0\0IDAT\0\0\0\0\0\0\0\0IEND\0\0\0\0");
    file
}

#[tokio::test]
async fn a_picture_comes_in_parts_and_is_a_picture() {
    let desk = desk();
    let put = |name: &str, kind: &str, total: usize, from: usize| Call::PutPicture {
        name: name.into(),
        media_type: kind.into(),
        total: total as u32,
        from: from as u32,
    };
    let file = png(16);
    let whole = file.len();
    desk.send(put("a", "image/png", whole, 0), &file[..20])
        .await
        .unwrap();
    assert_eq!(desk.screen.picture("a"), None);
    let gap = desk
        .send(put("a", "image/png", whole, 21), &file[21..])
        .await;
    assert!(gap.unwrap_err().said.contains("from 20 on"));
    desk.send(put("a", "image/png", whole, 20), &file[20..])
        .await
        .unwrap();
    assert_eq!(desk.screen.picture("a"), Some(("image/png".into(), file)));

    let large = png(MAX_PICTURE_SIDE + 1);
    let call = put("b", "image/png", large.len(), 0);
    assert_eq!(why(desk.send(call, &large).await), Why::Invalid);
    let call = put("b", "image/svg+xml", 6, 0);
    assert_eq!(why(desk.send(call, b"<svg/>").await), Why::Invalid);
    let call = put("b", "image/png", MAX_PICTURE + 1, 0);
    assert_eq!(why(desk.send(call, b"x").await), Why::Invalid);
    // Room is counted by what was announced.
    for n in 0..7 {
        let call = put(&format!("p{n}"), "image/png", MAX_PICTURE, 0);
        desk.send(call, b"x").await.unwrap();
    }
    let call = put("p8", "image/png", MAX_PICTURE, 0);
    assert_eq!(why(desk.send(call, b"x").await), Why::Unavailable);
    let forget = |name: &str| Call::ForgetPicture { name: name.into() };
    desk.call(forget("p0")).await.unwrap();
    assert_eq!(why(desk.call(forget("p0")).await), Why::NotFound);
}

fn upload(name: &str, size: u64) -> Upload {
    Upload {
        window: 0,
        id: "files".into(),
        name: name.into(),
        media_type: "text/plain".into(),
        size,
    }
}

impl Desk {
    /// The same, from a page that has not drawn the newest screen.
    fn did_on(&self, seen: u64, what: Happening) -> Answered<serde_json::Value> {
        let window = 0;
        self.screen
            .hear(vec![PageSays::Did { window, seen, what }])
            .remove(0)
    }
}

/// The page is a moment behind: the person acted on what stood there, and the
/// app has put something else in its place. Nothing of that reaches the app,
/// and what they do on the newest screen does, with its revision.
#[tokio::test]
async fn an_input_for_an_earlier_screen_never_reaches_a_new_button() {
    let desk = desk();
    let labelled = |label: &str| {
        let mut button = go();
        let Body::Button(it) = &mut button.body else {
            unreachable!()
        };
        it.label = label.into();
        button
    };
    let press = Happening::Pressed("go".into());
    desk.present(vec![labelled("Keep"), element("said", words("one"))])
        .await;
    let old = desk.seen();
    // Something else on the screen moves on, and the press still counts.
    desk.present(vec![labelled("Keep"), element("said", words("two"))])
        .await;
    desk.did_on(old, press.clone()).unwrap();
    let (seen, event) = desk.seen_events().await.remove(0);
    assert_eq!((seen, &event.what), (old, &press));

    desk.present(vec![labelled("Delete")]).await;
    assert_eq!(why(desk.did_on(old, press.clone())), Why::Conflict);
    // A page that does not say what it drew has nothing to act on.
    assert_eq!(why(desk.did_on(0, press.clone())), Why::Conflict);
    assert_eq!(desk.heard().await, []);
    let new = desk.seen();
    desk.did_on(new, press.clone()).unwrap();
    assert_eq!(desk.seen_events().await.remove(0).0, new);
}

/// What a form says beside its fields belongs to what the person sends.
#[tokio::test]
async fn a_form_that_says_something_else_is_not_sent() {
    let desk = desk();
    let pay = |sum: &str| {
        let form = Body::Form(Form {
            label: "Pay".into(),
            send_label: "Send".into(),
            enabled: true,
        });
        let mut said = element("sum", words(sum));
        said.parent = Some("pay".into());
        vec![element("pay", form), said]
    };
    let sent = Happening::FormSent("pay".into(), vec![]);
    desk.present(pay("5 ELA")).await;
    let old = desk.seen();
    desk.present(pay("500 ELA")).await;
    assert_eq!(why(desk.did_on(old, sent.clone())), Why::Conflict);
    assert_eq!(desk.heard().await, []);
    desk.did_on(desk.seen(), sent.clone()).unwrap();
    assert_eq!(desk.heard().await, [sent]);
}

/// A row is known by its key. When it says something else, a press on it was
/// meant for what it said before. A list that is sent again as it was costs
/// nobody a press.
#[tokio::test]
async fn a_row_that_changed_takes_no_press_for_what_it_said_before() {
    let desk = desk();
    let open = Happening::RowOpened("list".into(), "k1".into());
    let shows = |version| vec![element("list", Body::Rows(list(version, 3)))];
    desk.present(shows(1)).await;
    desk.call(part(1, 0, rows(0, 3))).await.unwrap();
    let old = desk.seen();
    desk.present(shows(2)).await;
    desk.call(part(2, 0, rows(0, 3))).await.unwrap();
    desk.did_on(old, open.clone()).unwrap();
    assert_eq!(desk.heard().await, std::slice::from_ref(&open));
    let mut changed = rows(0, 3);
    changed[1].cells = vec![vec![Span::plain("another file")]];
    desk.call(part(2, 0, changed)).await.unwrap();
    assert_eq!(why(desk.did_on(old, open.clone())), Why::Conflict);
    desk.did_on(desk.seen(), open.clone()).unwrap();
    assert_eq!(desk.all_heard().await, [open]);
}

/// The person chose for as long as they liked. The button that they pressed
/// has become another one meanwhile, so the app gets nothing, and the files
/// stay where they are.
#[tokio::test]
async fn files_chosen_for_another_button_are_not_handed_over() {
    let desk = desk();
    desk.present(vec![file_button(false)]).await;
    let old = desk.seen();
    let file = desk.screen.begin_upload(upload("a.txt", 1)).await.unwrap();
    desk.screen.put_upload(&file, 0, b"a").unwrap();
    let mut other = file_button(false);
    let Body::FileButton(button) = &mut other.body else {
        unreachable!()
    };
    button.label = "For somebody else".into();
    desk.present(vec![other]).await;
    let give = |seen| {
        let files = std::slice::from_ref(&file);
        desk.screen
            .give_files((0, seen), "files", None, files, vec![])
    };
    assert_eq!(why(give(old)), Why::Conflict);
    assert_eq!(desk.heard().await, []);
    give(desk.seen()).unwrap();
    assert_eq!(desk.heard().await.len(), 1);
}

#[tokio::test]
async fn a_file_from_the_device_comes_in_order_and_the_app_reads_it_after() {
    let desk = desk();
    desk.present(vec![file_button(false)]).await;
    let grant = desk
        .screen
        .begin_upload(upload("../a.txt", 6))
        .await
        .unwrap();
    let read = |from, max| Call::ReadFile {
        file: grant.clone(),
        from,
        max,
    };
    desk.screen.put_upload(&grant, 0, b"abc").unwrap();
    assert_eq!(why(desk.screen.put_upload(&grant, 4, b"e")), Why::Invalid);
    assert_eq!(
        why(desk.screen.put_upload(&grant, 3, b"defg")),
        Why::Invalid
    );
    let give = || {
        desk.screen.give_files(
            (0, desk.seen()),
            "files",
            None,
            std::slice::from_ref(&grant),
            vec![],
        )
    };
    assert_eq!(why(give()), Why::Conflict, "not whole");
    assert_eq!(why(desk.bytes(read(0, 6), b"").await), Why::NotFound);
    desk.screen.put_upload(&grant, 3, b"def").unwrap();
    give().unwrap();
    assert_eq!(why(give()), Why::Conflict, "given once");
    let event = desk.events().await.remove(0);
    assert!(event.press.is_some());
    let Happening::FilesChosen(id, files) = event.what else {
        panic!("{event:?}");
    };
    assert_eq!(
        (id.as_str(), files[0].name.as_str(), files[0].size),
        ("files", "..a.txt", 6)
    );
    assert_eq!(desk.bytes(read(2, 3), b"").await.unwrap(), b"cde");
    assert_eq!(desk.bytes(read(6, 3), b"").await.unwrap(), b"");
    assert_eq!(
        why(desk.bytes(read(0, MAX_PART as u32 + 1), b"").await),
        Why::Invalid
    );
    let other = Call::ReadFile {
        file: "own-file:other".into(),
        from: 0,
        max: 1,
    };
    assert_eq!(why(desk.bytes(other, b"").await), Why::Denied);
}

/// Every right of an app can end together while it runs on. A file from the
/// person's device that it was given goes with them, and its picture. One that
/// the person is still sending is not given yet, and stays theirs to give.
#[tokio::test]
async fn a_file_from_the_device_ends_with_every_other_right() {
    let desk = desk();
    let begun = async |name: &str| {
        let grant = desk.screen.begin_upload(upload(name, 3)).await.unwrap();
        desk.screen.put_upload(&grant, 0, b"abc").unwrap();
        grant
    };
    let give = |grant: &String| {
        let files = std::slice::from_ref(grant);
        let to = (0, desk.seen());
        desk.screen.give_files(to, "files", None, files, vec![])
    };
    let read = |grant: &String| Call::ReadFile {
        file: grant.clone(),
        from: 0,
        max: 3,
    };
    desk.present(vec![file_button(false)]).await;
    let (given, sent) = (begun("a.txt").await, begun("b.txt").await);
    give(&given).unwrap();
    desk.present(vec![file_button(false), image(&given)]).await;
    assert_eq!(desk.bytes(read(&given), b"").await.unwrap(), b"abc");
    let rights: Arc<dyn Rights> = desk.allowed.clone();
    assert!(desk.screen.has_given(&rights, &given));

    desk.screen.grants_ended();
    assert_eq!(why(desk.bytes(read(&given), b"").await), Why::Denied);
    assert!(!desk.screen.has_given(&rights, &given));
    assert!(!desk.screen.shows_picture(&Picture::File(given.clone())));
    let shown = Call::Present {
        window: 0,
        elements: vec![image(&given)],
    };
    assert_eq!(why(desk.call(shown).await), Why::Denied);
    assert!(desk.screen.file_picture(&given).await.is_err());

    give(&sent).unwrap();
    assert_eq!(desk.bytes(read(&sent), b"").await.unwrap(), b"abc");
}

#[tokio::test]
async fn a_file_that_does_not_fit_is_refused_before_it_travels() {
    let desk = desk();
    desk.present(vec![file_button(false), go()]).await;
    let begin = |upload| desk.screen.begin_upload(upload);
    assert_eq!(
        why(begin(upload("a.txt", MAX_FILE + 1)).await),
        Why::Invalid
    );
    let mut song = upload("a.mp3", 1);
    song.media_type = "audio/mpeg".into();
    assert_eq!(why(begin(song.clone()).await), Why::Invalid);
    song.name = "A.ZIP".into();
    begin(song).await.unwrap();
    let mut nowhere = upload("a.txt", 1);
    nowhere.id = "go".into();
    assert_eq!(why(begin(nowhere).await), Why::Conflict);
    // Ten of the largest fill what one run of an app may hold.
    for _ in 0..10 {
        begin(upload("a.txt", MAX_FILE)).await.unwrap();
    }
    assert_eq!(
        why(begin(upload("a.txt", MAX_FILE)).await),
        Why::Unavailable
    );
}

fn save(target: Target, size: usize) -> NewFile {
    NewFile {
        name: "out.txt".into(),
        media_type: "text/plain".into(),
        size: size as u64,
        target,
    }
}

async fn ending(desk: &Desk) -> Happening {
    loop {
        let wait = Call::NextEvents { wait_ms: 5_000 };
        let Reply::Seen(events) = desk.call(wait).await.unwrap() else {
            panic!("events");
        };
        assert!(!events.is_empty(), "no ending came");
        let ended = |(_, event): &(u64, Event)| matches!(event.what, Happening::Ended(..));
        if let Some((_, event)) = events.into_iter().find(ended) {
            return event.what;
        }
    }
}

#[tokio::test]
async fn a_save_goes_where_the_person_says_and_never_over_a_file_unasked() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let start = |press, size| Call::StartSave {
        press,
        file: save(Target::Library, size),
    };
    assert_eq!(why(desk.call(start(None, 3)).await), Why::Denied);
    let press = desk.press().await;
    let number = desk.number(start(Some(press), 3), b"").await;
    let put = |from| Call::PutSave { save: number, from };
    desk.send(put(0), b"ab").await.unwrap();
    assert_eq!(why(desk.send(put(1), b"b").await), Why::Invalid);
    let place = |name: &str, replace| {
        Some(Place {
            folder: "localhost://Users/me/Documents".into(),
            name: name.into(),
            replace,
        })
    };
    desk.screen.place(number, place("taken", false)).unwrap();
    assert_eq!(
        why(desk.screen.place(number, None)),
        Why::NotFound,
        "it has its place"
    );
    desk.send(put(2), b"c").await.unwrap();
    // Home says that the name is taken and asks again.
    let after = desk.look(0).await["revision"].as_u64().unwrap();
    let view = desk.screen.look(after, LONGEST_LOOK).await.unwrap();
    let asked = view["notices"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(asked["place"]["problem"], "there is a file of this name");
    assert!(desk.home.files.lock().unwrap().is_empty());
    desk.screen.place(number, place("taken", true)).unwrap();
    assert_eq!(
        ending(&desk).await,
        Happening::Ended(number, Ending::Done(3))
    );
    assert_eq!(desk.home.files.lock().unwrap()[0].1, b"abc");

    let press = desk.press().await;
    let number = desk.number(start(Some(press), 1), b"").await;
    desk.screen.place(number, None).unwrap();
    assert_eq!(
        ending(&desk).await,
        Happening::Ended(number, Ending::Cancelled)
    );
    let call = Call::PutSave {
        save: number,
        from: 0,
    };
    assert_eq!(why(desk.send(call, b"a").await), Why::NotFound);
}

#[tokio::test]
async fn a_save_for_the_device_is_whole_when_the_page_takes_it() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let press = desk.press().await;
    let call = Call::StartSave {
        press: Some(press),
        file: save(Target::Device, 4),
    };
    let number = desk.number(call, b"").await;
    let call = Call::PutSave {
        save: number,
        from: 0,
    };
    desk.send(call, b"abc").await.unwrap();
    assert_eq!(why(desk.screen.download(number, 0)), Why::NotFound);
    let call = Call::PutSave {
        save: number,
        from: 3,
    };
    desk.send(call, b"d").await.unwrap();
    assert_eq!(desk.look(0).await["notices"][0]["download"]["save"], number);
    desk.events().await;
    // An answer can get lost, the last one too: the page asks again.
    for from in [0, 0, 3, 3] {
        let part = desk.screen.download(number, from).unwrap();
        assert_eq!(part, b"abcd"[from as usize..]);
        assert!(desk.heard().await.is_empty(), "the page may not have it");
    }
    assert_eq!(desk.screen.download(number, 4).unwrap(), b"");
    assert_eq!(
        ending(&desk).await,
        Happening::Ended(number, Ending::Done(4))
    );
    assert_eq!(why(desk.screen.download(number, 4)), Why::NotFound);
    assert_eq!(why(desk.screen.download(number, 0)), Why::NotFound);
    for _ in 0..MAX_SAVES {
        let press = desk.press().await;
        let call = Call::StartSave {
            press: Some(press),
            file: save(Target::Device, 1),
        };
        desk.number(call, b"").await;
    }
    let press = desk.press().await;
    let call = Call::StartSave {
        press: Some(press),
        file: save(Target::Device, 1),
    };
    assert_eq!(why(desk.call(call).await), Why::Unavailable);
}

#[tokio::test]
async fn an_app_saves_over_a_file_only_with_that_right_and_the_revision_it_read() {
    let desk = desk();
    desk.present(vec![file_button(true)]).await;
    let held = |grant: &str, may_change| {
        let file = FileRef {
            grant: grant.into(),
            name: "a.txt".into(),
            size: 10,
            media_type: "text/plain".into(),
            may_change,
        };
        (file, "localhost://Users/me/a.txt".to_string())
    };
    desk.allowed.files.lock().unwrap().insert("g1".into());
    let files = vec![held("g1", true), held("g2", false)];
    desk.screen
        .give_files((0, desk.seen()), "files", None, &[], files)
        .unwrap();
    let read = Call::ReadFile {
        file: "g1".into(),
        from: 0,
        max: 10,
    };
    assert_eq!(desk.bytes(read, b"").await.unwrap(), b"0123456789");
    let over = |grant: &str| Call::StartSave {
        press: None,
        file: save(Target::Over(grant.into()), 2),
    };
    let (mine, other) = ("localhost://Users/me/a.txt", "localhost://Users/me/b.txt");
    assert!(desk.screen.changes(mine) && !desk.screen.changes(other));
    assert_eq!(why(desk.call(over("g2")).await), Why::Denied);
    assert_eq!(why(desk.call(over("g3")).await), Why::Denied);
    let number = desk.number(over("g1"), b"").await;
    let call = Call::PutSave {
        save: number,
        from: 0,
    };
    desk.send(call, b"hi").await.unwrap();
    assert_eq!(
        ending(&desk).await,
        Happening::Ended(number, Ending::Done(2))
    );
    let (destination, bytes) = desk.home.files.lock().unwrap()[0].clone();
    let expected = Destination::Over {
        resource: "localhost://Users/me/a.txt".into(),
        revision: Some("r1".into()),
    };
    assert_eq!((destination, bytes), (expected, b"hi".to_vec()));
    // A save that has begun goes over nothing once the right has ended.
    let late = desk.number(over("g1"), b"").await;
    desk.screen.grant_ended("g1", true);
    assert_eq!(why(desk.call(over("g1")).await), Why::Denied);
    let put = |save| Call::PutSave { save, from: 0 };
    desk.send(put(late), b"no").await.unwrap();
    let Happening::Ended(_, Ending::Failed(refused)) = ending(&desk).await else {
        panic!("the save went on");
    };
    assert_eq!(refused.why, Why::Denied);
    assert_eq!(desk.home.files.lock().unwrap().len(), 1);
}

/// What an app never read, it does not write over: somebody else may have
/// changed it. And what it opened with its right to Library ends with that.
#[tokio::test]
async fn a_file_that_an_app_opened_itself_is_changed_only_while_it_may_change_library() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let library = Service::Library.resource();
    let right = |action: &str| (library.clone(), action.to_string());
    let rights = || desk.allowed.rights.lock().unwrap();
    rights().extend([right("read"), right("write")]);
    desk.allowed.files.lock().unwrap().insert("g1".into());
    let open = Call::Ask {
        service: Service::Library,
        operation: "open".into(),
    };
    let params = json!({ "id": "g1", "may_change": true }).to_string();
    desk.bytes(open, params.as_bytes()).await.unwrap();
    let over = || Call::StartSave {
        press: None,
        file: save(Target::Over("g1".into()), 2),
    };
    let read = || Call::ReadFile {
        file: "g1".into(),
        from: 0,
        max: 10,
    };
    assert_eq!(why(desk.call(over()).await), Why::Conflict, "never read");
    desk.bytes(read(), b"").await.unwrap();
    let begun = desk.number(over(), b"").await;
    rights().remove(&right("write"));
    assert!(!desk.screen.changes("localhost://Users/me/secret/a.txt"));
    assert_eq!(why(desk.call(over()).await), Why::Denied);
    let put = Call::PutSave {
        save: begun,
        from: 0,
    };
    desk.send(put, b"no").await.unwrap();
    let ended = ending(&desk).await;
    assert!(matches!(ended, Happening::Ended(_, Ending::Failed(why)) if why.why == Why::Denied));
    assert!(desk.home.files.lock().unwrap().is_empty());
    desk.bytes(read(), b"").await.unwrap();
    rights().remove(&right("read"));
    assert_eq!(why(desk.bytes(read(), b"").await), Why::Denied);
}

fn provider(resource: &str) -> Call {
    Call::StartTask {
        work: v3::Work::Provider {
            resource: resource.into(),
            operation: "do".into(),
            grant: Some("g".into()),
        },
    }
}

#[tokio::test(start_paused = true)]
async fn a_task_goes_on_for_minutes_says_so_and_ends_once() {
    let desk = desk();
    let task = desk
        .number(provider("localhost://minutes"), b"result")
        .await;
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(desk.heard().await, [Happening::Moved(task, 0, None)]);
    tokio::time::sleep(Duration::from_secs(600)).await;
    let heard = desk.heard().await;
    assert_eq!(heard.last(), Some(&Happening::Ended(task, Ending::Done(6))));
    let read = |from| Call::ReadTask { task, from, max: 4 };
    assert_eq!(desk.bytes(read(0), b"").await.unwrap(), b"resu");
    assert_eq!(desk.bytes(read(4), b"").await.unwrap(), b"lt");
    assert_eq!(desk.bytes(read(6), b"").await.unwrap(), b"");
    assert_eq!(why(desk.bytes(read(0), b"").await), Why::NotFound);

    let slow = desk.number(provider("localhost://slow"), b"").await;
    tokio::time::sleep(Duration::from_secs(TASK_SECONDS + 1)).await;
    let heard = desk.heard().await;
    let Some(Happening::Ended(ended, Ending::Failed(late))) = heard.last() else {
        panic!("{heard:?}");
    };
    assert_eq!((*ended, late.why), (slow, Why::Timeout));
}

#[tokio::test(start_paused = true)]
async fn eight_tasks_at_once_and_a_cancelled_one_makes_room() {
    let desk = desk();
    let mut tasks = Vec::new();
    for _ in 0..MAX_TASKS {
        tasks.push(desk.number(provider("localhost://slow"), b"").await);
    }
    let one_more = || desk.call(provider("localhost://slow"));
    assert_eq!(why(one_more().await), Why::Unavailable);
    let cancel = Call::CancelTask { task: tasks[0] };
    desk.call(cancel.clone()).await.unwrap();
    assert_eq!(
        desk.heard().await,
        [Happening::Ended(tasks[0], Ending::Cancelled)]
    );
    assert_eq!(why(desk.call(cancel).await), Why::NotFound);
    one_more().await.unwrap();
    let large = vec![b' '; MAX_PARAMS + 1];
    let call = provider("localhost://slow");
    assert_eq!(why(desk.send(call, &large).await), Why::Invalid);
}

#[tokio::test(start_paused = true)]
async fn a_long_answer_can_be_read_while_it_comes() {
    let desk = desk();
    desk.allowed.allow(Service::Assistant, "write");
    let ask = Call::StartTask {
        work: v3::Work::Service {
            service: Service::Assistant,
            operation: "ask".into(),
        },
    };
    let task = desk.number(ask, b"{}").await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let read = Call::ReadTask {
        task,
        from: 0,
        max: 100,
    };
    assert_eq!(desk.bytes(read.clone(), b"").await.unwrap(), b"one two ");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(desk.bytes(read, b"").await.unwrap(), b"one two three");
    let heard = desk.heard().await;
    assert_eq!(
        heard.last(),
        Some(&Happening::Ended(task, Ending::Done(13)))
    );
}

/// What came before a task failed is there until the app read it, and it never
/// takes the place of a new task.
#[tokio::test(start_paused = true)]
async fn the_words_before_a_failure_can_still_be_read() {
    let desk = desk();
    desk.allowed.allow(Service::Assistant, "read");
    let follow = || Call::StartTask {
        work: v3::Work::Service {
            service: Service::Assistant,
            operation: "follow".into(),
        },
    };
    let read = |task, from| Call::ReadTask {
        task,
        from,
        max: 100,
    };
    let task = desk.number(follow(), b"{}").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let heard = desk.heard().await;
    let Some(Happening::Ended(ended, Ending::Failed(gone))) = heard.last() else {
        panic!("{heard:?}");
    };
    assert_eq!((*ended, gone.why), (task, Why::Unavailable));
    let words = desk.bytes(read(task, 0), b"").await.unwrap();
    assert_eq!(words, b"one two ");
    assert_eq!(desk.bytes(read(task, 8), b"").await.unwrap(), b"");
    assert_eq!(why(desk.bytes(read(task, 0), b"").await), Why::NotFound);

    // Nothing is left to read after a no, but that it was one. An app that closes
    // hears no events any more, and this is how it learns why a task failed.
    let denied = desk.number(follow(), br#"{"denied":true}"#).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let no = desk.bytes(read(denied, 0), b"").await.unwrap_err();
    assert_eq!(no, Refused::denied("Home was locked"));
    assert_eq!(why(desk.bytes(read(denied, 0), b"").await), Why::NotFound);

    let mut unread = Vec::new();
    for _ in 0..MAX_TASKS {
        unread.push(desk.number(follow(), b"{}").await);
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    desk.number(provider("localhost://slow"), b"").await;
    let first = desk.bytes(read(unread[0], 0), b"").await;
    assert_eq!(why(first), Why::NotFound, "the oldest one makes room");
    let last = desk.bytes(read(unread[7], 0), b"").await;
    assert_eq!(last.unwrap(), b"one two ");
    // Those that still run keep their places.
    for _ in 1..MAX_TASKS {
        desk.number(provider("localhost://slow"), b"").await;
    }
    let one_more = desk.call(provider("localhost://slow")).await;
    assert_eq!(why(one_more), Why::Unavailable);
}

fn ask(service: Service, operation: &str) -> Call {
    Call::Ask {
        service,
        operation: operation.into(),
    }
}

#[tokio::test]
async fn a_service_does_what_is_on_its_list_and_what_the_person_allowed() {
    let desk = desk();
    let unknown = desk.bytes(ask(Service::Contacts, "sign"), b"{}").await;
    assert_eq!(why(unknown), Why::NotFound);
    assert_eq!(
        why(desk.bytes(ask(Service::Contacts, "list"), b"{}").await),
        Why::Denied
    );
    desk.allowed.allow(Service::Contacts, "read");
    let answer = desk
        .bytes(ask(Service::Contacts, "list"), br#"{"a":1}"#)
        .await;
    let answer: serde_json::Value = serde_json::from_slice(&answer.unwrap()).unwrap();
    assert_eq!(answer["did"], json!(["contacts", "list"]));
    assert_eq!(answer["with"], json!({ "a": 1 }));
    // To read is not to change, and one service is not another.
    assert_eq!(
        why(desk.bytes(ask(Service::Contacts, "add"), b"{}").await),
        Why::Denied
    );
    assert_eq!(
        why(desk.bytes(ask(Service::Profile, "read"), b"{}").await),
        Why::Denied
    );
    for bad in [&b"[]"[..], b"{", b"\xff", br#"{"a":1,"a":2}"#] {
        assert_eq!(
            why(desk.bytes(ask(Service::Contacts, "list"), bad).await),
            Why::Invalid
        );
    }
    assert_eq!(desk.home.asked.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn home_asks_the_person_itself_and_an_app_cannot_answer() {
    let desk = desk();
    desk.allowed.allow(Service::Library, "write");
    let answers = |yes: bool| {
        let screen = desk.screen.clone();
        async move {
            let view = screen.look(0, LONGEST_LOOK).await.unwrap();
            let question = view["questions"][0].clone();
            assert_eq!(question["title"], "library delete?");
            let number = question["number"].as_u64().unwrap();
            screen
                .answer(number, yes.then(|| json!({ "yes": true })), "desk")
                .unwrap();
            assert_eq!(why(screen.answer(number, None, "desk")), Why::NotFound);
        }
    };
    let delete = || desk.bytes(ask(Service::Library, "delete"), b"{}");
    let (no, ()) = tokio::join!(delete(), answers(false));
    assert_eq!(no.unwrap_err(), Refused::denied("the person said no"));
    assert_eq!(desk.home.asked.load(Ordering::SeqCst), 0);
    let (yes, ()) = tokio::join!(delete(), answers(true));
    let yes: serde_json::Value = serde_json::from_slice(&yes.unwrap()).unwrap();
    assert_eq!(yes["consent"], json!({ "yes": true }));
    // What Home noted with its question goes along, and an app cannot say it for Home.
    let empty = || {
        desk.bytes(
            ask(Service::Library, "empty-trash"),
            br#"{"revision":"mine"}"#,
        )
    };
    let answers = async {
        let view = desk.screen.look(0, LONGEST_LOOK).await.unwrap();
        let question = &view["questions"][0];
        assert_eq!(question.get("noted"), None);
        let number = question["number"].as_u64().unwrap();
        desk.screen.answer(number, Some(json!({})), "desk").unwrap();
    };
    let (yes, ()) = tokio::join!(empty(), answers);
    let yes: serde_json::Value = serde_json::from_slice(&yes.unwrap()).unwrap();
    assert_eq!(yes["with"], json!({ "revision": "then" }));
    // Nobody answers.
    let begun = Instant::now();
    assert_eq!(why(delete().await), Why::Timeout);
    assert_eq!(begun.elapsed().as_secs(), QUESTION_SECONDS);
    assert_eq!(desk.look(0).await["questions"], json!([]));
}

/// The person takes the right back while Home asks. What they allow in Wallet is
/// done with their yes, so Wallet hears that nobody knows and not that nothing
/// was sent. What Home does only after the yes is not done at all.
#[tokio::test(start_paused = true)]
async fn a_right_that_ends_with_the_yes_leaves_nobody_sure() {
    let desk = desk();
    let ends = |service: Service| {
        let allowed = desk.allowed.clone();
        move || {
            let right = (service.resource(), "write".to_string());
            assert!(allowed.rights.lock().unwrap().remove(&right));
        }
    };
    let says_yes = async |first: Box<dyn FnOnce()>| {
        let view = desk.screen.look(0, LONGEST_LOOK).await.unwrap();
        let number = view["questions"][0]["number"].as_u64().unwrap();
        first();
        desk.screen.answer(number, Some(json!({})), "desk").unwrap();
    };
    for (service, operation, told) in [
        (Service::Wallet, "send", Why::Internal),
        (Service::Library, "delete", Why::Denied),
    ] {
        desk.allowed.allow(service, "write");
        let first: Box<dyn FnOnce()> = Box::new(ends(service));
        let (said, ()) = tokio::join!(desk.bytes(ask(service, operation), b"{}"), says_yes(first));
        assert_eq!(why(said), told, "{operation}");
        assert_eq!(desk.home.asked.load(Ordering::SeqCst), 0, "{operation}");
    }
    // Home does it, and the right ends before the app hears of it.
    desk.allowed.allow(Service::Library, "write");
    *desk.home.meanwhile.lock().unwrap() = Some(Box::new(ends(Service::Library)));
    let delete = desk.bytes(ask(Service::Library, "delete"), b"{}");
    let (said, ()) = tokio::join!(delete, says_yes(Box::new(|| ())));
    assert_eq!(why(said), Why::Internal);
    assert_eq!(desk.home.asked.load(Ordering::SeqCst), 1);
}

/// A person has the app open at the desk and on the phone. Home asks at the
/// desk. The phone can say neither yes nor no to it, for Home may have done it
/// already, and what Home does is under the sign-in that said yes.
#[tokio::test(start_paused = true)]
async fn a_question_its_yes_and_what_follows_are_of_one_sign_in() {
    let desk = desk();
    desk.allowed.allow(Service::Library, "write");
    let screen = &desk.screen;
    let answers = async {
        let view = screen.look(0, LONGEST_LOOK).await.unwrap();
        assert!(!view.to_string().contains("desk"), "{view}");
        let number = view["questions"][0]["number"].as_u64().unwrap();
        let yes = |at: &str| Some(json!({ "yes": at }));
        assert!(screen.is_asked_elsewhere(number, "phone"));
        for said in [yes("phone"), None] {
            assert_eq!(why(screen.answer(number, said, "phone")), Why::Denied);
        }
        assert!(!screen.is_asked_elsewhere(number, "desk"));
        screen.answer(number, yes("desk"), "desk").unwrap();
    };
    let delete = desk.bytes(ask(Service::Library, "delete"), b"{}");
    let (done, ()) = tokio::join!(delete, answers);
    let done: serde_json::Value = serde_json::from_slice(&done.unwrap()).unwrap();
    assert_eq!(done["consent"], json!({ "yes": "desk" }));
    assert_eq!(done["under"], "desk");

    // The person signs out at the desk. Nobody can answer there any more, so the
    // app goes on for the phone at once, and nothing was done. While
    // nobody knows whether they did, the question stays.
    let asked = desk.home.asked.load(Ordering::SeqCst);
    let begun = Instant::now();
    let signs_out = async {
        for known in [SignIn::NobodyKnows, SignIn::LooksEnded] {
            *desk.home.sign_in.lock().unwrap() = known;
            tokio::time::sleep(Duration::from_secs(10)).await;
            assert_eq!(desk.look(0).await["questions"].as_array().unwrap().len(), 1);
        }
        *desk.home.sign_in.lock().unwrap() = SignIn::Ended;
    };
    let delete = desk.bytes(ask(Service::Library, "delete"), b"{}");
    let (left, ()) = tokio::join!(delete, signs_out);
    assert_eq!(why(left), Why::Timeout);
    assert!(begun.elapsed().as_secs() <= 22, "{:?}", begun.elapsed());
    assert_eq!(desk.home.asked.load(Ordering::SeqCst), asked);
    assert_eq!(desk.look(0).await["questions"], json!([]));
}

/// The page of the desk goes away while Home asks there, and the desk's sign-in
/// stays. The phone still cannot answer. A new page of the desk finds the
/// question and answers it. Without one, the app waits for the time of a
/// question and no longer.
#[tokio::test(start_paused = true)]
async fn a_new_page_of_the_same_sign_in_answers_what_a_gone_page_left() {
    let desk = desk();
    desk.allowed.allow(Service::Library, "write");
    let screen = &desk.screen;
    let page = async |sign_in: &str| {
        while screen.inner().questions.is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let view = screen.look_window(0, 0, Duration::ZERO, Some(sign_in));
        let view = view.await.unwrap();
        view["questions"][0]["number"].as_u64().unwrap()
    };
    let delete = || desk.bytes(ask(Service::Library, "delete"), b"{}");
    let answers = async {
        let number = page("desk").await;
        // That page is gone.
        tokio::time::sleep(LOOKS_AGAIN * 2).await;
        assert!(!screen.inner().is_watched());
        assert_eq!(page("phone").await, number);
        assert!(screen.is_asked_elsewhere(number, "phone"));
        let yes = Some(json!({ "yes": true }));
        assert_eq!(
            why(screen.answer(number, yes.clone(), "phone")),
            Why::Denied
        );
        assert_eq!(page("desk").await, number);
        assert!(!screen.is_asked_elsewhere(number, "desk"));
        screen.answer(number, yes, "desk").unwrap();
    };
    let limit = Duration::from_secs(QUESTION_SECONDS + 5);
    let joined = tokio::time::timeout(limit, async { tokio::join!(delete(), answers) }).await;
    assert!(
        joined.is_ok(),
        "the new page of the desk did not answer the question"
    );
    let (done, ()) = joined.unwrap();
    let done: serde_json::Value = serde_json::from_slice(&done.unwrap()).unwrap();
    assert_eq!(done["under"], "desk");

    // Only the phone is there.
    let begun = Instant::now();
    let phone = async {
        let number = page("phone").await;
        assert!(screen.is_asked_elsewhere(number, "phone"));
        assert_eq!(why(screen.answer(number, None, "phone")), Why::Denied);
    };
    let joined = tokio::time::timeout(limit, async { tokio::join!(delete(), phone) }).await;
    assert!(
        joined.is_ok(),
        "the wait with only the phone there did not end"
    );
    let (left, ()) = joined.unwrap();
    assert_eq!(why(left), Why::Timeout);
    assert_eq!(begun.elapsed().as_secs(), QUESTION_SECONDS);
    assert_eq!(desk.look(0).await["questions"], json!([]));
}

/// What a person does in a window says that they use it. What the window tells by
/// itself does not.
#[test]
fn a_window_is_used_when_the_person_does_something_in_it() {
    let by_them = |said: serde_json::Value| {
        let said: PageSays = serde_json::from_value(said).unwrap();
        said.is_by_the_person()
    };
    let did = |what| json!({ "did": { "window": 0, "seen": 1, "what": what } });
    for what in [
        json!({ "pressed": "ask" }),
        json!({ "typed": ["a", "b"] }),
        json!({ "page_shown": ["parts", "second"] }),
        json!({ "row_unfolded": ["files", "a", true] }),
        json!({ "left": "dialog" }),
        json!({ "pointer": ["game", { "kind": "down", "x": 1, "y": 1, "buttons": 1,
                                      "wheel_x": 0, "wheel_y": 0 }] }),
    ] {
        assert!(by_them(did(what.clone())), "{what}");
    }
    for what in [
        json!({ "rows_wanted": ["files", 1, 0, 40] }),
        json!({ "window_shown": "compact" }),
        json!({ "selected": ["text", 0, 0] }),
        json!({ "pointer": ["game", { "kind": "move", "x": 1, "y": 1, "buttons": 0,
                                      "wheel_x": 0, "wheel_y": 0 }] }),
        json!({ "surface_active": ["game", false] }),
        json!("window_closed"),
    ] {
        assert!(!by_them(did(what.clone())), "{what}");
    }
    let wrote = json!({"window": 0, "id": "a", "seen": 1, "from": 0, "to": 0, "text": "b"});
    assert!(by_them(json!({ "wrote": wrote })));
    assert!(!by_them(json!({ "changed": { "service": "catalog" } })));
}

/// The person has the app open at the desk and on the phone, and presses on the
/// phone. What the page does for that press is done there and not at the desk.
/// A window that the app closes goes in both.
#[tokio::test]
async fn a_press_on_the_phone_opens_nothing_at_the_desk() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let screen = &desk.screen;
    let notices = async |after: u64, page: &str| {
        let view = screen.look_window(0, after, Duration::ZERO, Some(page));
        view.await.unwrap()["notices"].as_array().unwrap().clone()
    };
    let presses = async |page: &str| {
        let what = Happening::Pressed("go".into());
        let (window, seen) = (0, desk.seen());
        let says = vec![PageSays::Did { window, seen, what }];
        screen.hear_in(page, says).remove(0).unwrap();
        desk.all_events().await.pop().unwrap().press.unwrap()
    };
    let none = Vec::<serde_json::Value>::new();
    desk.allowed.allow(Service::Settings, "write");
    let early = desk.bytes(ask(Service::Settings, "open"), b"{}").await;
    assert_eq!(why(early), Why::Denied, "nobody did anything yet");
    for (page, other) in [("phone", "desk"), ("desk", "phone")] {
        let before = desk.seen();
        let press = presses(page).await;
        // The person does something else in the other page before the app acts.
        presses(other).await;
        let app = "wallet".into();
        let start = br#"{"request_id":"r-1"}"#;
        desk.send(Call::OpenApp { press, app }, start)
            .await
            .unwrap();
        // The other page looks first, and takes nothing away.
        assert_eq!(notices(before, other).await, none);
        let seen = desk.seen();
        assert_eq!(notices(seen, other).await, none);
        let here = notices(before, page).await;
        assert_eq!(here.len(), 1, "{page}: {here:?}");
        assert_eq!(here[0]["open_app"]["app"], "wallet");
        assert_eq!(notices(seen, page).await, none);
    }
    // A file that is saved comes to the page of its press, long after it.
    let press = presses("phone").await;
    let file = NewFile {
        name: "a.txt".into(),
        media_type: "text/plain".into(),
        size: 2,
        target: Target::Device,
    };
    let press = Some(press);
    let save = desk.send(Call::StartSave { press, file }, b"").await;
    let Reply::Number(save) = save.unwrap() else {
        panic!("a save has a number")
    };
    presses("desk").await;
    let before = desk.seen();
    let part = Call::PutSave { save, from: 0 };
    desk.send(part, b"ab").await.unwrap();
    assert_eq!(notices(before, "desk").await, none);
    assert_eq!(notices(before, "phone").await.len(), 1);

    // Settings opens a page of Home where the person did something last. What a
    // window tells by itself is not that.
    presses("phone").await;
    let shown = Happening::WindowShown(WindowWidth::Wide);
    let (window, seen) = (0, desk.seen());
    let says = vec![PageSays::Did {
        window,
        seen,
        what: shown,
    }];
    screen.hear_in("desk", says).remove(0).unwrap();
    // Nor is a press on a screen that has changed since, also when the window
    // tells something new with it.
    let says = [
        Happening::WindowShown(WindowWidth::Compact),
        Happening::Pressed("gone".into()),
    ];
    let says = says.map(|what| PageSays::Did { window, seen, what });
    let heard = screen.hear_in("desk", says.into());
    assert!(heard[0].is_ok() && heard[1].is_err(), "{heard:?}");
    // Nor is what Home itself tells the app while such a press is looked at.
    screen.in_page("desk", || screen.files_refused(0, "go", "too large"));
    let told = desk.events().await.pop().unwrap().what;
    assert_eq!(
        told,
        Happening::FilesRefused("go".into(), "too large".into())
    );
    let last = desk.home.used_in.lock().unwrap().last().cloned();
    assert_eq!(last.as_deref(), Some("phone"), "Home hears the same");
    // It hears it once for all that they do together.
    let told = || desk.home.used_in.lock().unwrap().len();
    let before = told();
    let says = [(); 3].map(|()| PageSays::Did {
        window,
        seen: desk.seen(),
        what: Happening::Pressed("go".into()),
    });
    let heard = screen.hear_in("phone", says.into());
    assert!(heard.iter().all(Result::is_ok), "{heard:?}");
    assert_eq!((told(), desk.all_heard().await.len()), (before + 1, 3));
    let before = desk.seen();
    let page = desk.bytes(ask(Service::Settings, "open"), b"{}").await;
    page.unwrap();
    assert_eq!(notices(before, "desk").await, none);
    assert!(notices(before, "phone").await[0]["home_opens"].is_object());

    // Both pages close the window, whichever looks first and again. One that
    // comes only afterwards has nothing to close.
    let before = desk.seen();
    desk.send(Call::CloseWindow { window: 0 }, b"")
        .await
        .unwrap();
    let close = [json!({ "close": true })];
    assert_eq!(notices(before, "desk").await, close);
    assert_eq!(notices(desk.seen(), "desk").await, none);
    assert_eq!(notices(before, "phone").await, close);
    assert_eq!(notices(desk.seen(), "phone").await, none);
    assert_eq!(notices(0, "tablet").await, none);
}

#[tokio::test(start_paused = true)]
async fn calls_to_services_have_a_number_and_a_time() {
    let desk = desk();
    desk.allowed.allow(Service::Contacts, "read");
    desk.allowed.allow(Service::Contacts, "write");
    let list = || desk.bytes(ask(Service::Contacts, "list"), b"{}");
    for _ in 0..CALLS_PER_MINUTE {
        list().await.unwrap();
    }
    let full = list().await.unwrap_err();
    assert_eq!(full.why, Why::Unavailable);
    assert!(full.said.contains("ask again in 6"), "{full}");
    tokio::time::advance(Duration::from_secs(61)).await;
    list().await.unwrap();

    let slow = || desk.bytes(ask(Service::Contacts, "refresh"), b"{}");
    let begun = Instant::now();
    let all = tokio::join!(
        slow(),
        slow(),
        slow(),
        slow(),
        slow(),
        slow(),
        slow(),
        slow(),
        slow()
    );
    assert_eq!(why(all.0), Why::Timeout);
    assert_eq!(begun.elapsed().as_secs(), SERVICE_SECONDS);
    assert_eq!(why(all.8), Why::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn a_game_needs_a_new_confirmation_for_each_close() {
    let desk = desk();
    let limit = Duration::from_secs(20);
    desk.present(vec![go()]).await;

    // Asking for more input after a failed save is not a confirmation.
    desk.does(Happening::WindowClosed).unwrap();
    assert_eq!(desk.heard().await, vec![Happening::WindowClosed]);
    assert!(desk.heard().await.is_empty());
    assert!(!desk.screen.confirmed_close(limit).await);

    // No answer in time. A late answer cannot confirm the next attempt.
    desk.does(Happening::WindowClosed).unwrap();
    assert_eq!(desk.heard().await, vec![Happening::WindowClosed]);
    let before = Instant::now();
    assert!(!desk.screen.confirmed_close(limit).await);
    assert_eq!(before.elapsed(), limit);
    desk.call(Call::CloseWindow { window: 0 }).await.unwrap();
    desk.does(Happening::WindowClosed).unwrap();
    assert_eq!(desk.heard().await, vec![Happening::WindowClosed]);
    assert!(desk.heard().await.is_empty());
    assert!(!desk.screen.confirmed_close(limit).await);

    desk.does(Happening::WindowClosed).unwrap();
    assert_eq!(desk.heard().await, vec![Happening::WindowClosed]);
    desk.call(Call::CloseWindow { window: 0 }).await.unwrap();
    assert!(desk.heard().await.is_empty());
    assert!(desk.screen.confirmed_close(limit).await);
    assert_eq!(desk.look(0).await["notices"], json!([]));

    desk.does(Happening::WindowClosed).unwrap();
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    assert_eq!(desk.heard().await.len(), 2);
    desk.call(Call::CloseWindow { window: 0 }).await.unwrap();
    assert!(!desk.screen.confirmed_close(limit).await);
    assert_eq!(desk.look(0).await["notices"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn an_app_whose_window_was_closed_has_time_to_save() {
    let long = Duration::from_secs(20);
    let desk = desk();
    desk.present(vec![go()]).await;
    assert!(!desk.screen.is_left(long).await, "nobody closed it");

    // It saves, and then asks what comes next.
    desk.does(Happening::WindowClosed).unwrap();
    let before = Instant::now();
    let app = async {
        assert_eq!(desk.heard().await, vec![Happening::WindowClosed]);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(desk.heard().await, vec![]);
    };
    let (left, ()) = tokio::join!(desk.screen.is_left(long), app);
    assert!(left);
    assert_eq!(before.elapsed(), Duration::from_secs(3));

    // One that never asks again does not stay for ever.
    desk.does(Happening::WindowClosed).unwrap();
    assert_eq!(desk.heard().await, vec![Happening::WindowClosed]);
    assert!(desk.screen.is_left(long).await);
    assert_eq!(before.elapsed(), Duration::from_secs(23));

    // The person opened it again meanwhile.
    desk.does(Happening::WindowClosed).unwrap();
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    assert!(!desk.screen.is_left(long).await);
}

#[tokio::test]
async fn only_an_app_that_may_read_a_service_hears_that_it_changed() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let changed = || {
        vec![PageSays::Changed {
            service: Service::Contacts,
        }]
    };
    desk.screen.hear(changed())[0].as_ref().unwrap();
    assert_eq!(desk.heard().await, vec![]);
    desk.allowed.allow(Service::Contacts, "read");
    desk.screen.hear(changed())[0].as_ref().unwrap();
    let told = Happening::ServiceChanged("contacts".into());
    assert_eq!(desk.heard().await, vec![told]);
}

#[tokio::test]
async fn a_file_of_the_library_comes_without_its_place() {
    let desk = desk();
    desk.allowed.allow(Service::Library, "read");
    let answer = desk
        .bytes(ask(Service::Library, "open"), b"{}")
        .await
        .unwrap();
    let answer = String::from_utf8(answer).unwrap();
    assert!(answer.contains("shared-file:1"));
    assert!(!answer.contains("secret"), "{answer}");
}

fn game(sound: bool) -> Surface {
    Surface {
        label: "Game".into(),
        width: 4,
        height: 2,
        inputs: Inputs::KEYS,
        sound,
        shows: None,
    }
}

fn frame(height: u32) -> Call {
    let area = Area {
        x: 0,
        y: 0,
        width: 4,
        height,
    };
    Call::Show {
        window: 0,
        id: "game".into(),
        pixels: Pixels::Rgb565,
        area,
    }
}

/// A website in Browser comes from its service. The app puts nothing over it.
#[tokio::test]
async fn an_app_sends_nothing_to_a_picture_that_home_draws() {
    let desk = desk();
    let page = Surface {
        shows: Some("browser:0123".into()),
        ..game(true)
    };
    desk.present(vec![element("game", Body::Surface(page))])
        .await;
    let sound = Call::Play {
        window: 0,
        id: "game".into(),
        rate: 48_000,
        channels: 1,
    };
    for (call, bytes) in [(frame(2), &[0; 16]), (sound, &[0; 16])] {
        let refused = desk.send(call, bytes).await.unwrap_err();
        assert_eq!(refused.why, Why::Invalid, "{refused:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn pictures_keep_the_beat_and_nobody_sees_them_when_nobody_looks() {
    let desk = desk();
    desk.present(vec![element("game", Body::Surface(game(true)))])
        .await;
    // Nobody looks: the app is told so, slowly.
    let begun = Instant::now();
    assert_eq!(desk.send(frame(2), &[0; 16]).await, Ok(Reply::Yes(false)));
    assert_eq!(begun.elapsed(), Duration::from_secs(1));

    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    let screen = desk.screen.clone();
    let page = tokio::spawn(async move { screen.look(9_999, LONGEST_LOOK).await });
    let screen = desk.screen.clone();
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    let watcher = tokio::spawn(async move {
        let mut first = true;
        while let Some(packed) = screen.next_media(0, "game", first).await {
            first = false;
            if packed.first() == Some(&1) {
                assert_eq!(packed.len(), 10 + 16);
                count.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    tokio::task::yield_now().await;
    let begun = Instant::now();
    for _ in 0..120 {
        assert_eq!(desk.send(frame(2), &[0; 16]).await, Ok(Reply::Yes(true)));
    }
    let took = begun.elapsed().as_millis();
    assert!((1_900..2_100).contains(&took), "120 pictures in {took} ms");
    assert!(seen.load(Ordering::SeqCst) >= 118);

    // The page is gone: two more wait for it, then nobody sees them, and the
    // next picture has to be whole.
    watcher.abort();
    let _ = watcher.await;
    page.abort();
    let _ = page.await;
    let mut last = Reply::Yes(true);
    for _ in 0..4 {
        last = desk.send(frame(1), &[0; 8]).await.unwrap();
    }
    assert_eq!(last, Reply::Yes(false));
}

#[tokio::test]
async fn a_surface_refuses_a_wrong_picture_and_too_much_sound() {
    let desk = desk();
    desk.present(vec![element("game", Body::Surface(game(true)))])
        .await;
    assert_eq!(why(desk.send(frame(2), &[0; 15]).await), Why::Invalid);
    assert_eq!(why(desk.send(frame(3), &[0; 24]).await), Why::Invalid);
    let play = |id: &str| Call::Play {
        window: 0,
        id: id.into(),
        rate: 48_000,
        channels: 1,
    };
    let tenth = [0; 9_600];
    assert_eq!(desk.number(play("game"), &tenth).await, 100);
    let waits = desk.number(play("game"), &tenth).await;
    assert!((190..=200).contains(&waits), "{waits}");
    assert_eq!(why(desk.send(play("game"), &tenth).await), Why::Unavailable);
    assert_eq!(why(desk.send(play("other"), &tenth).await), Why::NotFound);
    desk.present(vec![element("game", Body::Surface(game(false)))])
        .await;
    assert_eq!(why(desk.send(play("game"), &tenth).await), Why::Invalid);
}

#[tokio::test]
async fn background_reads_do_not_show_a_hidden_window() {
    let desk = desk();
    let read = || desk.screen.look(1, Duration::ZERO);
    assert!(read().await.is_some());
    assert!(!desk.screen.has_visible_window());
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    assert!(desk.screen.has_visible_window());
    desk.does(Happening::WindowHidden).unwrap();
    assert!(read().await.is_some());
    assert!(!desk.screen.has_visible_window());
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    assert!(desk.screen.has_visible_window());
}

#[tokio::test(start_paused = true)]
async fn an_app_works_as_much_as_somebody_looks_at_it() {
    let desk = desk();
    desk.present(vec![element("game", Body::Surface(game(false)))])
        .await;
    let work = desk.screen.work();
    let now = || *work.borrow();
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    assert_eq!(
        now(),
        Work::Hidden,
        "a page that does not ask does not look"
    );
    let screen = desk.screen.clone();
    let page = tokio::spawn(async move { screen.look(9_999, LONGEST_LOOK).await });
    tokio::task::yield_now().await;
    assert_eq!(now(), Work::Shown);
    desk.send(frame(2), &[0; 16]).await.unwrap();
    assert_eq!(now(), Work::Moving);
    desk.does(Happening::WindowHidden).unwrap();
    assert_eq!(now(), Work::Hidden);
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    assert_ne!(now(), Work::Hidden);
    page.abort();
    let _ = page.await;
    tokio::time::sleep(LOOKS_AGAIN + Duration::from_millis(1)).await;
    assert_eq!(now(), Work::Hidden, "the page is gone");
}

/// One question can wait for many screens. It says that something is new and
/// not what, and the app works as for a look.
#[tokio::test(start_paused = true)]
async fn a_page_can_wait_for_news_without_the_news() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let begun = desk.look(0).await["revision"].as_u64().unwrap();
    assert!(!desk.screen.is_newer(begun));
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    desk.present(vec![go(), element("a", words("more"))]).await;
    assert!(desk.screen.is_newer(begun));
    desk.screen.newer(begun).await;
    let seen = desk.look(begun).await["revision"].as_u64().unwrap();
    let work = desk.screen.work();
    let screen = desk.screen.clone();
    let waits = tokio::spawn(async move { screen.newer(seen).await });
    tokio::time::sleep(LOOKS_AGAIN * 2).await;
    assert!(!waits.is_finished());
    assert_eq!(*work.borrow(), Work::Shown, "somebody looks all the while");
    desk.present(vec![element("a", words("one"))]).await;
    waits.await.unwrap();
    let screen = desk.screen.clone();
    let waits = tokio::spawn(async move { screen.newer(9_999).await });
    tokio::task::yield_now().await;
    desk.screen.close();
    waits.await.unwrap();
    assert!(desk.screen.is_newer(9_999), "the end is news too");
}

/// One run can stand on two pages, on a desk and on a phone. A page hears that
/// the other one was hidden, so it can say that somebody still looks.
#[tokio::test]
async fn a_page_hears_that_another_page_of_the_run_was_hidden() {
    let desk = desk();
    desk.present(vec![go()]).await;
    desk.does(Happening::WindowShown(WindowWidth::Wide))
        .unwrap();
    let view = desk.screen.look(0, Duration::ZERO).await.unwrap();
    assert_eq!(view["windows"][0]["shown"], true);
    let seen = view["revision"].as_u64().unwrap();
    let page = desk.screen.look(seen, LONGEST_LOOK);
    let other = async { desk.does(Happening::WindowHidden).unwrap() };
    let (view, _) = tokio::join!(page, other);
    let view = view.unwrap();
    assert!(view["revision"].as_u64() > Some(seen));
    assert_eq!(view["windows"][0]["shown"], false);
}

/// A page can go without a word, when its browser is closed. The app hears from
/// the next one that somebody looks, and not again while that page goes on.
#[tokio::test]
async fn an_app_hears_that_somebody_looks_from_each_page_that_begins() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let shown = || Happening::WindowShown(WindowWidth::Wide);
    let mut heard = Vec::new();
    for page in 0..2 {
        let view = desk.screen.look(0, Duration::ZERO).await.unwrap();
        assert_eq!(view["windows"][0]["shown"], false, "page {page}");
        for _ in 0..2 {
            desk.does(shown()).unwrap();
            let seen = view["revision"].as_u64().unwrap();
            desk.screen.look(seen, Duration::ZERO).await.unwrap();
        }
        heard.extend(desk.heard().await);
    }
    assert_eq!(heard, [shown(), shown()]);
}

#[tokio::test]
async fn nothing_is_left_when_the_app_has_stopped() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let waiting = desk.call(Call::NextEvents { wait_ms: 30_000 });
    let looking = desk.screen.look(9_999, LONGEST_LOOK);
    let stop = async {
        tokio::task::yield_now().await;
        desk.screen.close();
    };
    let (waited, looked, ()) = tokio::join!(waiting, looking, stop);
    assert_eq!(why(waited), Why::Denied);
    assert_eq!(looked, None, "a page that waits hears that the app stopped");
    let call = Call::Present {
        window: 0,
        elements: vec![],
    };
    assert_eq!(why(desk.call(call).await), Why::Denied);
    assert_eq!(why(desk.does(Happening::Pressed("go".into()))), Why::Denied);
    assert_eq!(desk.screen.look(0, Duration::ZERO).await, None);
}

/// Home's page waits for news when the app ends. It hears the end at once.
#[tokio::test]
async fn a_page_that_waits_hears_that_the_app_has_stopped() {
    let desk = desk();
    desk.present(vec![go()]).await;
    let view = desk.screen.look(0, Duration::ZERO).await.unwrap();
    let seen = view["revision"].as_u64().unwrap();
    let page = desk.screen.look(seen, LONGEST_LOOK);
    let stop = async {
        tokio::task::yield_now().await;
        desk.screen.close();
    };
    let (view, ()) = tokio::join!(page, stop);
    assert_eq!(view, None);
}

#[tokio::test]
async fn a_page_that_looks_hears_that_the_app_has_stopped() {
    let desk = desk();
    let shown = desk.present(vec![go()]).await;
    let looks = desk.screen.look(shown, Duration::from_secs(30));
    let stop = async { desk.screen.close() };
    let (seen, ()) = tokio::join!(biased; looks, stop);
    assert_eq!(seen, None);
    assert_eq!(desk.screen.inner().lookers, 0);
}

#[tokio::test]
async fn focusing_a_window_clears_earlier_focus_on_other_windows() {
    let desk = desk();
    let open = Call::OpenWindow {
        window: WindowSpec {
            title: "More".into(),
            width: WindowWidth::Medium,
        },
    };
    assert_eq!(desk.number(open, b"").await, 1);
    desk.present(vec![go()]).await;
    desk.call(Call::Present {
        window: 1,
        elements: vec![go()],
    })
    .await
    .unwrap();
    let before = desk.look(0).await["revision"].as_u64().unwrap();

    // Two opens within one poll window: only the latest window keeps focus.
    desk.call(Call::Focus {
        window: 0,
        id: "go".into(),
    })
    .await
    .unwrap();
    desk.call(Call::Focus {
        window: 1,
        id: "go".into(),
    })
    .await
    .unwrap();
    // A refused focus leaves the current window focus untouched.
    assert_eq!(
        why(desk
            .call(Call::Focus {
                window: 0,
                id: "missing".into(),
            })
            .await),
        Why::NotFound
    );

    let view = desk.look(before).await;
    assert_eq!(view["windows"][0].get("focus"), None);
    assert_eq!(view["windows"][1]["focus"], json!("go"));

    // Focusing window 0 again clears window 1's focus.
    let after_one = view["revision"].as_u64().unwrap();
    desk.call(Call::Focus {
        window: 0,
        id: "go".into(),
    })
    .await
    .unwrap();
    let view = desk.look(before).await;
    assert_eq!(view["windows"][0]["focus"], json!("go"));
    assert_eq!(view["windows"][1].get("focus"), None);
    let delta = desk.look(after_one).await;
    assert_eq!(delta["windows"][0]["focus"], json!("go"));
    assert_eq!(delta["windows"][1].get("focus"), None);
}
