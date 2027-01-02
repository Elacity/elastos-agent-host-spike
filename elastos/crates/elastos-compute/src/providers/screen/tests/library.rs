//! Files that go between an app and the person's Library by the service.

use super::super::library::LEFT_ALONE;
use super::*;

/// A person who lets the app read and change their Library, and a button for
/// files.
async fn library() -> Desk {
    let desk = desk();
    desk.allowed.allow(Service::Library, "read");
    desk.allowed.allow(Service::Library, "write");
    desk.present(vec![file_button(false)]).await;
    desk
}

impl Desk {
    /// A file from the device that the person gave the app.
    async fn given(&self, name: &str, bytes: &[u8]) -> String {
        let size = bytes.len() as u64;
        let grant = self.screen.begin_upload(upload(name, size)).await.unwrap();
        self.screen.put_upload(&grant, 0, bytes).unwrap();
        self.screen
            .give_files(
                (0, self.seen()),
                "files",
                None,
                std::slice::from_ref(&grant),
                vec![],
            )
            .unwrap();
        self.events().await;
        grant
    }

    async fn library(
        &self,
        operation: &str,
        params: serde_json::Value,
    ) -> Answered<serde_json::Value> {
        let params = params.to_string();
        let answer = self
            .bytes(ask(Service::Library, operation), params.as_bytes())
            .await?;
        Ok(serde_json::from_slice(&answer).unwrap())
    }

    async fn reads(&self, grant: &str) -> Answered<Vec<u8>> {
        let read = Call::ReadFile {
            file: grant.into(),
            from: 0,
            max: 100,
        };
        self.bytes(read, b"").await
    }
}

fn grant_of(answer: &serde_json::Value) -> String {
    let name = answer["file"]["resource"].as_str().unwrap();
    name.strip_prefix(GIVEN).unwrap().to_owned()
}

#[tokio::test]
async fn a_file_the_person_gave_goes_into_a_folder_and_out_of_the_apps_hands() {
    let desk = library().await;
    let grant = desk.given("a.txt", b"whole").await;
    let kept = desk
        .library(
            "keep",
            json!({ "in": "localhost://Documents/", "file": format!("{GIVEN}{grant}") }),
        )
        .await
        .unwrap();
    // The answer is what Home says of the object now.
    assert_eq!(kept["did"], json!(["library", "look"]));
    assert_eq!(kept["with"], json!({ "id": "localhost://Documents/a.txt" }));
    let place = Destination::New(Place {
        folder: "localhost://Documents".into(),
        name: "a.txt".into(),
        replace: false,
    });
    assert_eq!(
        *desk.home.files.lock().unwrap(),
        [(place, b"whole".to_vec())]
    );
    assert_eq!(why(desk.reads(&grant).await), Why::Denied);
    let again = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}") });
    assert_eq!(why(desk.library("keep", again).await), Why::NotFound);
}

#[tokio::test]
async fn a_kept_file_that_cannot_be_looked_at_still_has_its_revision() {
    let desk = library().await;
    let grant = desk.given("unseen", b"whole").await;
    let keep = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}") });
    let kept = desk.library("keep", keep).await.unwrap();
    let object = &kept["object"];
    assert_eq!(object["id"], "localhost://Documents/unseen", "{kept}");
    assert_eq!(object["kind"], "file");
    assert_eq!(object["revision"], "r2");
}

#[tokio::test]
async fn a_file_that_did_not_arrive_stays_with_the_app() {
    let desk = library().await;
    let grant = desk.given("a.txt", b"whole").await;
    let keep = |name: &str| json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}"), "name": name });
    assert_eq!(
        why(desk.library("keep", keep("taken")).await),
        Why::Conflict
    );
    assert_eq!(desk.reads(&grant).await.unwrap(), b"whole");
    for bad in ["", "..", "a/b", "a\nb"] {
        assert_eq!(why(desk.library("keep", keep(bad)).await), Why::Invalid);
    }
    let more = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}"), "replace": true });
    assert_eq!(why(desk.library("keep", more).await), Why::Invalid);
    assert!(desk.home.files.lock().unwrap().is_empty());
    desk.library("keep", keep("b.txt")).await.unwrap();
    assert_eq!(desk.home.files.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_stopped_keep_leaves_the_file_with_the_app() {
    let desk = library().await;
    let grant = desk.given("a.txt", b"whole").await;
    let keep =
        json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}"), "name": "slow" });
    let keeping = desk.library("keep", keep.clone());
    let stopped = tokio::time::timeout(Duration::from_millis(20), keeping).await;
    assert!(stopped.is_err(), "Home keeps this one for ever");
    assert_eq!(desk.reads(&grant).await.unwrap(), b"whole");
}

#[tokio::test]
async fn a_copy_of_a_file_of_the_library_is_kept_and_the_right_stays() {
    let desk = library().await;
    let opened = desk.library("open", json!({ "id": "shared-file:7" })).await;
    let grant = grant_of(&opened.unwrap());
    let keep = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}") });
    assert_eq!(why(desk.library("keep", keep.clone()).await), Why::Denied);
    desk.allowed.files.lock().unwrap().insert(grant.clone());
    desk.library("keep", keep).await.unwrap();
    assert_eq!(desk.home.files.lock().unwrap()[0].1, b"0123456789");
    assert_eq!(desk.reads(&grant).await.unwrap(), b"0123456789");
}

/// An app asks for the right to a file by the name in Home's answer. It gets one
/// only for a file that this run was given and may still read.
#[tokio::test]
async fn the_name_of_a_file_is_good_for_what_this_run_was_given_and_still_has() {
    let desk = library().await;
    let rights: Arc<dyn Rights> = desk.allowed.clone();
    let has = |name: &str| desk.screen.has_given(&rights, name);
    let own = desk.given("a.txt", b"whole").await;
    assert!(has(&own) && !has("own-file:other") && !has(""));
    let keep = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{own}") });
    // Only the name as the grant says it is one.
    let bare = json!({ "in": "localhost://Documents", "file": own });
    assert_eq!(why(desk.library("keep", bare).await), Why::NotFound);
    desk.library("keep", keep).await.unwrap();
    assert!(!has(&own), "it is in Library now");

    let opened = desk.library("open", json!({ "id": "shared-file:7" })).await;
    let opened = opened.unwrap();
    assert!(opened["file"].get("grant").is_none(), "{opened}");
    let name = grant_of(&opened);
    assert!(!has(&name), "the book of this run does not have it");
    desk.allowed.files.lock().unwrap().insert(name.clone());
    assert!(has(&name));
    desk.allowed.rights.lock().unwrap().clear();
    assert!(!has(&name), "the person took back the right to Library");
}

/// Whichever way an app goes to a file that it has from Library: it shows,
/// reads and copies it for as long as it may read Library.
#[tokio::test]
async fn a_file_from_library_is_shown_and_copied_only_while_the_app_may_read_library() {
    let desk = library().await;
    let read = (Service::Library.resource(), "read".to_string());
    let own = desk.given("a.txt", b"whole").await;
    let opened = desk.library("open", json!({ "id": "shared-file:7" })).await;
    let opened = grant_of(&opened.unwrap());
    desk.allowed.files.lock().unwrap().insert(opened.clone());
    let packed = desk.library("pack", json!({ "ids": ["a"], "as": "zip" }));
    let packed = grant_of(&packed.await.unwrap());
    let list = element("list", Body::Rows(list(1, 1)));
    let row = |grant: &str| {
        let mut row = rows(0, 1).remove(0);
        row.picture = Some(Picture::File(grant.into()));
        part(1, 0, vec![row])
    };
    let keep = |grant: &str, name: &str| json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}"), "name": name });

    for grant in [&opened, &packed] {
        let shown = Picture::File(grant.clone());
        desk.allowed.allow(Service::Library, "read");
        desk.present(vec![image(grant), list.clone()]).await;
        desk.call(row(grant)).await.unwrap();
        assert!(desk.screen.file_picture(grant).await.is_ok());

        desk.allowed.rights.lock().unwrap().remove(&read);
        assert_eq!(
            why(desk.screen.file_picture(grant).await),
            Why::Denied,
            "{grant}"
        );
        desk.screen.grant_ended("the right to Library", false);
        assert!(!desk.screen.shows_picture(&shown), "{grant}");
        let again = Call::Present {
            window: 0,
            elements: vec![image(grant), list.clone()],
        };
        assert_eq!(why(desk.call(again).await), Why::Denied, "{grant}");
        let edits = vec![Edit::Put(image(grant))];
        let change = Call::Change { window: 0, edits };
        assert_eq!(why(desk.call(change).await), Why::Denied, "{grant}");
        assert_eq!(why(desk.call(row(grant)).await), Why::Denied, "{grant}");
        assert_eq!(why(desk.reads(grant).await), Why::Denied, "{grant}");
        let kept = desk.library("keep", keep(grant, "copy")).await;
        assert_eq!(why(kept), Why::Denied, "{grant}");
    }
    assert!(desk.home.files.lock().unwrap().is_empty());

    // What the person gave themselves is not from Library.
    desk.present(vec![image(&own)]).await;
    assert_eq!(desk.screen.file_picture(&own).await.unwrap(), b"whole");
    desk.library("keep", keep(&own, "own.txt")).await.unwrap();
}

/// A copy takes its time. When the person takes the right to change Library
/// back meanwhile, nothing goes into it, and the app still has the file.
#[tokio::test]
async fn a_copy_under_way_ends_with_the_right_to_change_library() {
    let desk = library().await;
    let opened = desk.library("open", json!({ "id": "shared-file:7" })).await;
    let grant = grant_of(&opened.unwrap());
    desk.allowed.files.lock().unwrap().insert(grant.clone());
    let write = (Service::Library.resource(), "write".to_string());
    *desk.allowed.ends_with_a_read.lock().unwrap() = Some(write);
    let keep = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}") });
    assert_eq!(why(desk.library("keep", keep).await), Why::Denied);
    assert!(desk.home.files.lock().unwrap().is_empty());
    assert_eq!(desk.reads(&grant).await.unwrap(), b"0123456789");
}

#[tokio::test]
async fn who_may_only_read_keeps_nothing() {
    let desk = desk();
    desk.allowed.allow(Service::Library, "read");
    desk.present(vec![file_button(false)]).await;
    let grant = desk.given("a.txt", b"whole").await;
    let keep = json!({ "in": "localhost://Documents", "file": format!("{GIVEN}{grant}") });
    assert_eq!(why(desk.library("keep", keep).await), Why::Denied);
    assert!(desk.home.files.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn empty_files_need_no_read_to_make_room_for_the_next() {
    let desk = library().await;
    let empty =
        json!({"pack": "empty", "name": "Empty.txt", "size": 0, "media_type": "text/plain"});
    for _ in 0..17 {
        desk.screen
            .hold(empty.to_string().into_bytes())
            .await
            .unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn a_picture_can_go_after_it_was_read_and_left_the_screen() {
    let desk = library().await;
    let open = || desk.library("open", json!({ "id": "elastos://shared" }));
    let shown = grant_of(&open().await.unwrap());
    desk.present(vec![image(&shown)]).await;
    assert_eq!(
        desk.screen.file_picture(&shown).await.unwrap(),
        b"0123456789"
    );
    let mut others = Vec::new();
    for _ in 0..16 {
        tokio::time::advance(Duration::from_millis(1)).await;
        let next = grant_of(&open().await.unwrap());
        assert_eq!(
            desk.screen.file_picture(&next).await.unwrap(),
            b"0123456789"
        );
        others.push(next);
    }
    assert!(desk.screen.shows_picture(&Picture::File(shown.clone())));
    assert_eq!(why(desk.reads(&others[0]).await), Why::Denied);
    desk.present(vec![file_button(false)]).await;
    open().await.unwrap();
    assert_eq!(why(desk.reads(&shown).await), Why::Denied);
}

#[tokio::test(start_paused = true)]
async fn several_objects_come_as_one_file_and_one_that_is_read_stays() {
    let desk = library().await;
    let pack = || desk.library("pack", json!({ "ids": ["a", "b"], "as": "zip" }));
    let mut packed = Vec::new();
    for _ in 0..16 {
        tokio::time::advance(Duration::from_millis(1)).await;
        let answer = pack().await.unwrap();
        let file = &answer["file"];
        assert_eq!(
            (&file["name"], &file["size"]),
            (&json!("Two.zip"), &json!(10))
        );
        assert!(!answer.to_string().contains("pack-1"), "{answer}");
        packed.push(grant_of(&answer));
    }
    // The app may still want to read each of them.
    assert_eq!(why(pack().await), Why::Unavailable);
    assert_eq!(desk.reads(&packed[2]).await.unwrap(), b"0123456789");
    // A file that somebody shared comes the same way.
    let shared = desk.library("open", json!({ "id": "elastos://shared" }));
    let shared = grant_of(&shared.await.unwrap());
    assert_eq!(why(desk.reads(&packed[2]).await), Why::Denied);
    assert_eq!(why(pack().await), Why::Unavailable);
    // One that the app has left alone goes for a new one, the oldest first.
    tokio::time::advance(LEFT_ALONE).await;
    assert_eq!(desk.reads(&shared).await.unwrap(), b"0123456789");
    let (a, b) = (pack().await.unwrap(), pack().await.unwrap());
    assert_eq!(why(desk.reads(&shared).await), Why::Denied, "read whole");
    assert_eq!(why(desk.reads(&packed[0]).await), Why::Denied);
    for grant in [&packed[1], &packed[15], &grant_of(&a), &grant_of(&b)] {
        assert_eq!(desk.reads(grant).await.unwrap(), b"0123456789");
    }
    let half = desk.library("pack", json!({ "ids": ["half"], "as": "zip" }));
    assert_eq!(why(half.await), Why::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn a_packed_folder_goes_whole_to_the_device_and_one_file_stays_small() {
    let desk = library().await;
    let pack = |what: &str| desk.library("pack", json!({ "ids": [what], "as": "zip" }));
    let small = grant_of(&pack("large").await.unwrap());
    assert_eq!(why(pack("folder").await), Why::Unavailable, "it goes alone");
    tokio::time::advance(LEFT_ALONE).await;
    let folder = pack("folder").await.unwrap();
    assert_eq!(folder["file"]["size"], FOLDER);
    assert_eq!(why(desk.reads(&small).await), Why::Denied);
    assert_eq!(why(pack("more").await), Why::Invalid);

    let grant = grant_of(&folder);
    let save = |target, press| Call::StartSave {
        press: Some(press),
        file: NewFile {
            name: "Pictures.zip".into(),
            media_type: "application/zip".into(),
            size: FOLDER,
            target,
        },
    };
    desk.present(vec![file_button(false), go()]).await;
    let to_library = save(Target::Library, desk.press().await);
    assert_eq!(why(desk.call(to_library).await), Why::Invalid);
    let number = save(Target::Device, desk.press().await);
    let number = desk.number(number, b"").await;
    let mut from = 0;
    while from < FOLDER {
        let read = Call::ReadFile {
            file: grant.clone(),
            from,
            max: MAX_PART as u32,
        };
        let part = desk.bytes(read, b"").await.unwrap();
        let put = Call::PutSave { save: number, from };
        desk.send(put, &part).await.unwrap();
        from += part.len() as u64;
    }
    let view = desk.look(0).await;
    let notice = view["notices"].as_array().unwrap().last().unwrap();
    assert_eq!(notice["download"]["size"], FOLDER);
}

#[tokio::test(start_paused = true)]
async fn four_of_the_largest_files_are_as_much_as_a_run_reads_at_once() {
    let desk = library().await;
    let large = || desk.library("pack", json!({ "ids": ["large"], "as": "zip" }));
    let mut first = String::new();
    for number in 0..4 {
        tokio::time::advance(Duration::from_millis(1)).await;
        let file = grant_of(&large().await.unwrap());
        if number == 0 {
            first = file;
        }
    }
    let small = || desk.library("pack", json!({ "ids": ["a"], "as": "zip" }));
    assert_eq!(why(small().await), Why::Unavailable);
    tokio::time::advance(LEFT_ALONE).await;
    small().await.unwrap();
    assert_eq!(why(desk.reads(&first).await), Why::Denied);
}

/// Home's own sheet comes with a press of the person, once, and not by itself.
#[tokio::test]
async fn homes_sheet_for_one_person_opens_with_a_press_only() {
    let desk = desk();
    desk.allowed.allow(Service::Library, "write");
    desk.present(vec![go()]).await;
    let file = json!({ "id": "localhost://Documents/a.txt" });
    let alone = desk.library("share-with", file.clone()).await;
    assert_eq!(why(alone), Why::Denied);
    desk.press().await;
    let opened = desk.library("share-with", file.clone()).await.unwrap();
    assert_eq!(opened, json!({}), "the app learns nothing of it");
    let view = desk.look(0).await;
    let notice = view["notices"].as_array().unwrap().last().unwrap();
    assert!(notice["home_opens"].is_object(), "{notice}");
    assert_eq!(why(desk.library("share-with", file).await), Why::Denied);
}
