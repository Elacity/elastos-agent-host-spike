//! A file that one contact can open, and nobody else.

use super::person_share::{self, NewShare, PersonShare};
use super::*;

const OWNER: &str = "did:key:z6MkShareOwner";
const ALMA: &str = "did:key:z6MkAlma";
const BO: &str = "did:key:z6MkBo";
const FILE: &str = "Documents/contract.txt";

impl Home {
    fn library(&self) -> LibraryContext<'_> {
        LibraryContext::existing(self.dir.path(), self.principal).unwrap()
    }

    async fn share(
        &self,
        request_id: &str,
        path: &str,
        person: &str,
    ) -> anyhow::Result<(PersonShare, bool)> {
        self.share_version(request_id, path, person, None).await
    }

    async fn share_version(
        &self,
        request_id: &str,
        path: &str,
        person: &str,
        if_revision: Option<&str>,
    ) -> anyhow::Result<(PersonShare, bool)> {
        let new = NewShare {
            request_id,
            uri: &self.uri(path),
            if_revision,
            person,
            person_name: person.rsplit("Mk").next().unwrap(),
        };
        person_share::share(self.dir.path(), &self.registry, &self.library(), new).await
    }

    async fn stop(&self, path: &str, person: &str) -> usize {
        let (dir, uri) = (self.dir.path(), self.uri(path));
        person_share::stop(dir, &self.registry, &self.library(), &uri, person)
            .await
            .unwrap()
    }

    /// Two people can open the file. Home stops while it gets the name `to`, before the
    /// file has gone there or after that.
    async fn is_stopped_in_a_move(&self, to: &str, gone: bool) -> PersonShare {
        self.write(FILE, b"rent").await;
        let (share, _) = self.share("request-1", FILE, ALMA).await.unwrap();
        self.share("request-2", FILE, BO).await.unwrap();
        let _writer = hold_writer().await;
        let (dir, library) = (self.dir.path(), self.library());
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            person_share::follow_file(dir, &library, &self.uri(FILE), &self.uri(to), || {
                if gone {
                    self.puts_the_file_at(to).unwrap();
                }
                panic!("Home stopped here")
            })
        }));
        assert!(stopped.is_err());
        assert!(self.readers(&share.cid).is_empty());
        let all = person_share::all(dir, &library).unwrap();
        assert_eq!(all.len(), 2, "the records are at the old name");
        share
    }

    /// The file is at its new place and gone from the old one, as after a move.
    fn puts_the_file_at(&self, to: &str) -> anyhow::Result<()> {
        let (dir, library) = (self.dir.path(), self.library());
        let place = |path: &str| library_target(dir, self.principal, &self.uri(path)).unwrap();
        let (from, to) = (place(FILE), place(to));
        let bytes = read_library_file_bytes_in_context(dir, &library, &from)?;
        library.write(dir, &to.uri, &to.path, &bytes, true)?;
        fs::remove_file(&from.path)?;
        Ok(())
    }

    /// Who may read `cid` from this Home, of the people named here.
    fn readers(&self, cid: &str) -> Vec<&'static str> {
        let Some(audience) = published_cid_audience(self.dir.path(), cid) else {
            return Vec::new();
        };
        assert!(!audience.any_peer);
        assert!(!audience.admits("did:key:z6MkSomebodyElse", ALMA));
        let people = [ALMA, BO, "did:key:z6MkCy"];
        (people.into_iter())
            .filter(|person| audience.admits(self.principal, person))
            .collect()
    }
}

/// A Home that keeps a stored copy for each share, and releases it.
async fn home_with_copies() -> Home {
    let home = home(OWNER).await;
    home.content.copies.store(true, Ordering::SeqCst);
    let ipfs = home.content.clone();
    let registered = home.registry.register_sub_provider("ipfs", ipfs).await;
    registered.unwrap();
    home
}

fn code(refused: anyhow::Result<(PersonShare, bool)>) -> &'static str {
    let error = refused.expect_err("Home shares nothing here");
    find_library_refusal(&error)
        .unwrap_or_else(|| panic!("{error:#}"))
        .code
}

#[tokio::test]
async fn one_contact_can_open_a_shared_file_until_it_is_taken_back() {
    let home = home_with_copies().await;
    home.write(FILE, b"rent").await;
    let (alma, made) = home.share("request-1", FILE, ALMA).await.unwrap();
    assert!(made);
    assert_eq!(home.readers(&alma.cid), [ALMA]);
    // As for all contacts, it is served only while the file is there.
    let place = rooted_localhost_fs_path(home.dir.path(), &home.uri(FILE)).unwrap();
    let aside = place.with_extension("aside");
    std::fs::rename(&place, &aside).unwrap();
    assert!(home.readers(&alma.cid).is_empty());
    std::fs::rename(&aside, &place).unwrap();
    // It is not a publication: contacts in general get nothing.
    let audience = published_cid_audience(home.dir.path(), &alma.cid).unwrap();
    assert!(audience.principals.is_empty());
    let object = home.stat(FILE).await;
    assert_eq!(object["published"], false, "{object}");
    assert_eq!(object["shared_with"], json!(["Alma"]), "{object}");

    let (bo, _) = home.share("request-2", FILE, BO).await.unwrap();
    assert_eq!(bo.cid, alma.cid);
    assert_eq!(home.readers(&bo.cid), [ALMA, BO]);
    let pins = home.requests("publish");
    let copies: Vec<_> = pins.iter().map(|pin| pin["copy_id"].clone()).collect();
    assert_eq!(copies.len(), 2);
    assert_ne!(copies[0], copies[1], "each share has a copy of its own");

    // One share ends. The other one still needs the bytes.
    arm_move_gap(4);
    assert_eq!(home.stop(FILE, ALMA).await, 1);
    assert!(!take_move_gap(4), "the ended share was never written");
    assert_eq!(home.readers(&bo.cid), [BO]);
    assert_eq!(home.stat(FILE).await["shared_with"], json!(["Bo"]));
    assert_eq!(
        home.stop(FILE, ALMA).await,
        0,
        "a second press ends nothing"
    );
    assert_eq!(home.stop(FILE, BO).await, 1);
    assert!(home.readers(&bo.cid).is_empty());
    assert!(home.stat(FILE).await["shared_with"].is_null());
    let releases = home.requests("runtime_remove_stored_copy");
    let released: Vec<_> = (releases.iter())
        .map(|request| (request["id"].clone(), request["shared"].clone()))
        .collect();
    assert_eq!(
        released,
        [
            (copies[0].clone(), json!(true)),
            (copies[1].clone(), json!(false))
        ]
    );
}

#[tokio::test]
async fn a_replacement_does_not_inherit_one_contact_shares() {
    for action in ["write", "rename", "startup"] {
        let (home, _store) = home_that_starts_again(OWNER).await;
        let dir = home.dir.path();
        home.write(FILE, b"rent").await;
        let (first, _) = home.share("request-1", FILE, ALMA).await.unwrap();
        home.share("request-2", FILE, BO).await.unwrap();
        assert_eq!(home.readers(&first.cid), [ALMA, BO]);
        fs::remove_file(home.path(FILE)).unwrap();
        assert!(home.readers(&first.cid).is_empty());
        match action {
            "startup" => settle_copy_notes(dir, &home.registry).await,
            "rename" => {
                let from = "Documents/new.txt";
                home.write(from, b"new").await;
                let request = json!({"uri": home.uri(from), "name": "contract.txt"});
                let moved = home.call("rename", request).await;
                assert_eq!(moved["status"], "ok", "{moved}");
            }
            _ => {
                home.write(FILE, b"new").await;
            }
        }
        assert!(
            load_published_index(dir).unwrap().people.is_empty(),
            "{action}"
        );
        assert!(person_share::of_file(dir, &home.library(), &home.uri(FILE))
            .unwrap()
            .is_empty());
        if action == "startup" {
            home.write(FILE, b"new").await;
        }
        assert!(home.stat(FILE).await["shared_with"].is_null());
        rebuild_published_cids(dir).unwrap();
        assert!(home.readers(&first.cid).is_empty(), "{action}");
        assert_eq!(code(home.share("request-1", FILE, ALMA).await), "withdrawn");
    }
}

#[tokio::test]
async fn the_same_request_is_one_share_and_stays_ended() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let (first, made) = home.share("request-1", FILE, ALMA).await.unwrap();
    let (again, made_again) = home.share("request-1", FILE, ALMA).await.unwrap();
    assert!(made && !made_again);
    assert_eq!(again.cid, first.cid);
    // The same version for the same person is the share that is there.
    let written_otherwise = format!("{FILE}/ ");
    let (same, made) = (home.share("request-2", &written_otherwise, ALMA))
        .await
        .unwrap();
    assert!(!made);
    assert_eq!(same.shared_at, first.shared_at);
    assert_eq!(home.requests("publish").len(), 1);

    home.stop(FILE, ALMA).await;
    assert_eq!(code(home.share("request-1", FILE, ALMA).await), "withdrawn");
    assert!(home.readers(&first.cid).is_empty());
    let (_, made) = home.share("request-3", FILE, ALMA).await.unwrap();
    assert!(made, "a new press shares it again");
    assert_eq!(home.readers(&first.cid), [ALMA]);
}

#[tokio::test]
async fn a_share_that_was_never_sent_is_undone_and_can_be_asked_again() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let dir = home.dir.path();
    person_share::undo(dir, &home.registry, &home.library(), &share)
        .await
        .unwrap();
    assert!(home.readers(&share.cid).is_empty());
    let (_, made) = home.share("request-1", FILE, ALMA).await.unwrap();
    assert!(made);
}

#[tokio::test]
async fn a_copy_that_could_not_go_is_released_the_next_time() {
    let home = home_with_copies().await;
    home.write(FILE, b"rent").await;
    let (first, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.content.down.store(true, Ordering::SeqCst);
    assert_eq!(home.stop(FILE, ALMA).await, 1);
    assert!(
        home.readers(&first.cid).is_empty(),
        "the share ends all the same"
    );
    home.content.down.store(false, Ordering::SeqCst);
    home.share("request-2", FILE, BO).await.unwrap();
    home.stop(FILE, BO).await;
    let released = home.requests("runtime_remove_stored_copy");
    let ids: BTreeSet<_> = (released.iter())
        .map(|request| request["id"].as_str().unwrap())
        .collect();
    assert_eq!(released.len(), 3, "the first copy was asked for twice");
    assert_eq!(ids.len(), 2);
    home.stop(FILE, BO).await;
    let again = home.requests("runtime_remove_stored_copy").len();
    assert_eq!(again, 3, "what is released stays so");
}

/// Home stops, or its file store does not answer, at a moment when no share
/// names a stored copy. The next start releases exactly that one. A stop during a
/// rename leaves none: the share comes back with its copy, as
/// `the_shares_of_a_file_follow_it_after_a_stopped_rename` says.
#[tokio::test]
async fn a_start_releases_the_copy_that_a_share_with_one_person_left() {
    for stop in ["sharing", "taking back", "undoing"] {
        let (home, store) = home_that_starts_again(OWNER).await;
        let dir = home.dir.path();
        home.write(FILE, b"rent").await;
        if stop == "sharing" {
            arm_move_gap(1);
        }
        let shared = home.share("request-1", FILE, ALMA).await;
        assert_eq!(shared.is_ok(), stop != "sharing", "{stop}");
        assert_eq!(copy_notes(&home).is_empty(), shared.is_ok(), "{stop}");
        store.down.store(true, Ordering::SeqCst);
        match (stop, shared) {
            ("taking back", _) => assert_eq!(home.stop(FILE, ALMA).await, 1),
            ("undoing", Ok((share, _))) => {
                person_share::undo(dir, &home.registry, &home.library(), &share)
                    .await
                    .unwrap()
            }
            _ => {}
        }
        // A store that does not answer leaves the note for a later start.
        settle_copy_notes(dir, &home.registry).await;
        let notes = copy_notes(&home);
        assert_eq!(notes.len(), 1, "{stop}: {notes:?}");
        store.down.store(false, Ordering::SeqCst);
        settle_copy_notes(dir, &home.registry).await;
        settle_copy_notes(dir, &home.registry).await;
        assert!(copy_notes(&home).is_empty(), "{stop}");
        let released = store.released.lock().unwrap().clone();
        assert_eq!(released.len(), 1, "{stop}: {released:?}");
        let id = released[0]["id"].as_str().unwrap();
        assert_eq!(notes[0], format!("{id}.json"), "{stop}");
    }
}

/// A note can outlive its moment. It takes no copy from a share that somebody
/// can open, and none that may hold the only bytes of a file that is gone.
#[tokio::test]
async fn a_start_leaves_the_copy_that_a_share_with_one_person_still_has() {
    for left in ["share", "file gone", "shared again"] {
        let (home, store) = home_that_starts_again(OWNER).await;
        let dir = home.dir.path();
        home.write(FILE, b"rent").await;
        if left == "shared again" {
            let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
            store.down.store(true, Ordering::SeqCst);
            person_share::undo(dir, &home.registry, &home.library(), &share)
                .await
                .unwrap();
            store.down.store(false, Ordering::SeqCst);
            home.share("request-1", FILE, ALMA).await.unwrap();
        } else {
            // Home stops after the record and before the note goes.
            arm_move_gap(2);
            assert!(home.share("request-1", FILE, ALMA).await.is_err());
        }
        assert_eq!(copy_notes(&home).len(), 1, "{left}");
        if left == "file gone" {
            fs::remove_file(home.path(FILE)).unwrap();
        }
        reconcile_published_cids(dir);
        settle_copy_notes(dir, &home.registry).await;
        assert!(copy_notes(&home).is_empty(), "{left}");
        assert!(store.released.lock().unwrap().is_empty(), "{left}");
        let shares = person_share::of_file(dir, &home.library(), &home.uri(FILE)).unwrap();
        assert_eq!(shares.is_empty(), left == "file gone", "{left}");
    }
}

#[tokio::test]
async fn a_new_version_is_a_share_of_its_own_and_both_end_together() {
    let home = home(OWNER).await;
    home.write(FILE, b"first").await;
    let (first, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let object = home.write(FILE, b"second").await;
    // Home sends what the person saw, or nothing.
    let stale = home.share_version("request-2", FILE, ALMA, Some(&first.revision));
    assert_eq!(code(stale.await), "stale_revision");
    let revision = object["revision"].as_str();
    let (second, made) = home
        .share_version("request-2", FILE, ALMA, revision)
        .await
        .unwrap();
    assert!(made);
    assert_ne!(first.cid, second.cid);
    let kept = person_share::of_file(home.dir.path(), &home.library(), &home.uri(FILE)).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(home.stat(FILE).await["shared_with"], json!(["Alma"]));
    assert_eq!(home.stop(FILE, ALMA).await, 2);
    assert!(home.readers(&first.cid).is_empty() && home.readers(&second.cid).is_empty());
}

#[tokio::test]
async fn a_share_goes_along_with_its_file_and_comes_before_its_deletion() {
    let home = home(OWNER).await;
    home.write("Documents/Home/a.txt", b"rent").await;
    let (share, _) = home
        .share("request-1", "Documents/Home/a.txt", ALMA)
        .await
        .unwrap();
    let rename = json!({ "uri": home.uri("Documents/Home/a.txt"), "name": "b.txt" });
    let renamed = home.call("rename", rename).await;
    assert_eq!(renamed["status"], "ok", "{renamed}");
    let folder = json!({ "uri": home.uri("Documents/Home"), "name": "House" });
    assert_eq!(home.call("rename", folder).await["status"], "ok");
    let moved = "Documents/House/b.txt";
    assert_eq!(home.stat(moved).await["shared_with"], json!(["Alma"]));
    assert_eq!(home.readers(&share.cid), [ALMA]);
    // A new file at the old place is shared with nobody.
    home.write("Documents/Home/a.txt", b"other").await;
    assert!(home.stat("Documents/Home/a.txt").await["shared_with"].is_null());

    for uri in [moved, "Documents/House"] {
        let trash = home.call("trash", json!({ "uri": home.uri(uri) })).await;
        assert_refused(&trash, "published_withdraw_first");
    }
    assert_eq!(home.stop(moved, ALMA).await, 1);
    let trash = home.call("trash", json!({ "uri": home.uri(moved) })).await;
    assert_eq!(trash["status"], "ok", "{trash}");
}

#[tokio::test]
async fn a_restart_ends_person_shares_left_at_the_old_name() {
    let (home, _store) = home_that_starts_again(OWNER).await;
    let dir = home.dir.path();
    let other = "Documents/other.txt";
    home.write(FILE, b"rent").await;
    home.write(other, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let (kept, _) = home.share("request-2", other, BO).await.unwrap();
    assert_eq!(share.cid, kept.cid);

    // Home stopped after moving the file, before its shares followed it.
    std::fs::rename(home.path(FILE), home.path("Documents/moved.txt")).unwrap();
    reconcile_published_cids(dir);
    settle_copy_notes(dir, &home.registry).await;
    home.write(FILE, b"new file").await;
    assert_eq!(home.readers(&share.cid), [BO]);
    assert!(home.stat(FILE).await["shared_with"].is_null());
    reconcile_published_cids(dir);
    assert_eq!(home.readers(&share.cid), [BO]);
}

/// Home stops at a moment of a rename. The next start finishes it: the people who
/// could open the file still can, wherever it is now, and nothing is served twice.
#[tokio::test]
async fn the_shares_of_a_file_follow_it_after_a_stopped_rename() {
    let moved = "Documents/moved.txt";
    for stop in ["before the file", "after the file", "between the records"] {
        for again in [false, true] {
            let case = format!("{stop}, {again}");
            let (home, store) = home_that_starts_again(OWNER).await;
            let dir = home.dir.path();
            home.write(FILE, b"rent").await;
            let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
            home.share("request-2", FILE, BO).await.unwrap();
            assert!(copy_notes(&home).is_empty(), "{case}");
            let (from, to) = (home.uri(FILE), home.uri(moved));
            {
                let _writer = hold_writer().await;
                let library = home.library();
                if stop == "between the records" {
                    arm_move_gap(1);
                }
                let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    person_share::follow_file(dir, &library, &from, &to, || {
                        assert_ne!(stop, "before the file", "Home stopped here");
                        home.puts_the_file_at(moved)?;
                        assert_ne!(stop, "after the file", "Home stopped here");
                        Ok(())
                    })
                }));
                assert!(!matches!(stopped, Ok(Ok(()))), "{case}: it did not stop");
            }
            assert!(home.readers(&share.cid).is_empty(), "{case}");
            let place = if stop == "before the file" {
                FILE
            } else {
                moved
            };
            reconcile_published_cids(dir);
            if again && place == moved {
                // The person renames it once more before Home has looked.
                let name = json!({ "uri": home.uri(moved), "name": "last.txt" });
                let renamed = home.call("rename", name).await;
                assert_eq!(renamed["status"], "ok", "{case}: {renamed}");
            }
            let place = match again && place == moved {
                true => "Documents/last.txt",
                false => place,
            };
            for _ in 0..2 {
                settle_copy_notes(dir, &home.registry).await;
                assert_eq!(home.readers(&share.cid), [ALMA, BO], "{case}");
                let mut names = home.stat(place).await["shared_with"].clone();
                names.as_array_mut().unwrap().sort_by_key(Value::to_string);
                assert_eq!(names, json!(["Alma", "Bo"]), "{case}");
                let all = person_share::all(dir, &home.library()).unwrap();
                assert_eq!(all.len(), 2, "{case}");
            }
            assert!(store.released.lock().unwrap().is_empty(), "{case}");
            let notes = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/Moving"));
            let left = runtime_json_names(dir, &notes).unwrap();
            assert!(left.is_empty(), "{case}: {left:?}");
            assert_eq!(home.stop(place, ALMA).await, 1, "{case}");
            assert_eq!(home.readers(&share.cid), [BO], "{case}");
        }
    }
}

/// Home stopped while a shared file moved, and the person is faster than the next
/// start. The file is not deleted while somebody can open it, also when Home cannot
/// give it its shares back now, and the same request makes no second share.
#[tokio::test]
async fn a_file_is_not_deleted_before_its_shares_followed_it() {
    let folder = "Documents/Home";
    let moved = "Documents/Home/moved.txt";
    for (first, stuck) in [
        (folder, false),
        (moved, false),
        (folder, true),
        (moved, true),
    ] {
        let case = format!("{first}, {stuck}");
        let (home, share) = home_with_a_stopped_rename(moved).await;
        let place = hex::encode(Sha256::digest(home.uri(moved).as_bytes()));
        let place = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/SharedWith/{place}"));
        let in_the_way = rooted_localhost_fs_path(home.dir.path(), &place).unwrap();
        if stuck {
            fs::write(&in_the_way, b"in the way").unwrap();
        }
        let trash = home.call("trash", json!({ "uri": home.uri(first) })).await;
        assert_refused(&trash, "published_withdraw_first");
        assert!(home.path(moved).is_file(), "{case}");
        if stuck {
            assert!(home.readers(&share.cid).is_empty(), "{case}");
            fs::remove_file(&in_the_way).unwrap();
            let trash = home.call("trash", json!({ "uri": home.uri(first) })).await;
            assert_refused(&trash, "published_withdraw_first");
        }
        assert_eq!(home.readers(&share.cid), [ALMA, BO], "{case}");
        assert_eq!(home.stop(moved, ALMA).await, 1, "{case}");
        assert_eq!(home.stop(moved, BO).await, 1, "{case}");
        let trash = home.call("trash", json!({ "uri": home.uri(first) })).await;
        assert_eq!(trash["status"], "ok", "{case}: {trash}");
    }
}

#[tokio::test]
async fn a_request_that_comes_again_after_a_stopped_rename_makes_no_second_share() {
    let moved = "Documents/moved.txt";
    let (home, share) = home_with_a_stopped_rename(moved).await;
    let (again, made) = home.share("request-1", moved, ALMA).await.unwrap();
    assert!(!made);
    assert_eq!(again.cid, share.cid);
    assert_eq!(home.requests("publish").len(), 2);
    assert_eq!(home.readers(&share.cid), [ALMA, BO]);
    // It also stays ended.
    assert_eq!(home.stop(moved, ALMA).await, 1);
    assert_eq!(
        code(home.share("request-1", moved, ALMA).await),
        "withdrawn"
    );
}

/// The file is gone from its new place, too, before its shares followed it. The
/// request that made a share hears so under both names.
#[tokio::test]
async fn a_new_file_does_not_inherit_the_shares_of_a_stopped_rename() {
    let moved = "Documents/moved.txt";
    for cleared in [false, true] {
        let (home, share) = match cleared {
            true => home_with_a_stopped_rename(moved).await,
            false => home_that_stopped_behind_the_file(moved).await,
        };
        let dir = home.dir.path();
        fs::remove_file(home.path(moved)).unwrap();
        home.write(moved, b"new").await;
        home.write(FILE, b"new").await;
        settle_copy_notes(dir, &home.registry).await;
        reconcile_published_cids(dir);
        for path in [moved, FILE] {
            let case = format!("{cleared}, {path}");
            assert!(home.stat(path).await["shared_with"].is_null(), "{case}");
            let again = home.share("request-1", path, ALMA).await;
            assert_eq!(code(again), "withdrawn", "{case}");
        }
        assert!(home.readers(&share.cid).is_empty(), "{cleared}");
    }
}

/// The first record is at the new name and could not be served. Home goes on without a
/// new start, and everybody whose name stands at the file can open it.
#[tokio::test]
async fn a_move_that_could_not_serve_its_first_share_serves_it_when_it_goes_on() {
    let moved = "Documents/moved.txt";
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    {
        let _writer = hold_writer().await;
        let (from, to) = (home.uri(FILE), home.uri(moved));
        arm_move_gap(2);
        let stopped =
            person_share::follow_file(home.dir.path(), &home.library(), &from, &to, || {
                home.puts_the_file_at(moved)
            });
        assert_eq!(
            stopped.unwrap_err().to_string(),
            "publish index stopped after the record"
        );
    }
    assert!(home.readers(&share.cid).is_empty());
    let (_, made) = home.share("request-1", moved, ALMA).await.unwrap();
    assert!(!made);
    let mut names = home.stat(moved).await["shared_with"].clone();
    names.as_array_mut().unwrap().sort_by_key(Value::to_string);
    assert_eq!(names, json!(["Alma", "Bo"]));
    assert_eq!(home.readers(&share.cid), [ALMA, BO]);
}

/// Home stops at any step of a move, and then the file is gone from its new place, too.
/// Whatever had been written there, nobody has a share of that name any more.
#[tokio::test]
async fn no_share_is_left_where_a_stopped_move_lost_its_file() {
    use elastos_common::durable_file::stop_after;
    let (folder, moved) = ("Documents/Home", "Documents/Home/moved.txt");
    let mut half = 0;
    for steps in 0.. {
        let (home, _store) = home_that_starts_again(OWNER).await;
        let (dir, library) = (home.dir.path(), home.library());
        home.write("Documents/Home/other.txt", b"other").await;
        home.write(FILE, b"rent").await;
        let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
        home.share("request-2", FILE, BO).await.unwrap();
        let done = {
            let _writer = hold_writer().await;
            stop_after(steps, || {
                person_share::follow_file(dir, &library, &home.uri(FILE), &home.uri(moved), || {
                    home.puts_the_file_at(moved)
                })
            })
        };
        if let Some(done) = done {
            done.unwrap();
            break;
        }
        if home.path(FILE).exists() {
            continue;
        }
        let there = person_share::of_file(dir, &library, &home.uri(moved)).unwrap();
        half += usize::from(there.len() == 1);
        fs::remove_file(home.path(moved)).unwrap();

        for path in [moved, FILE] {
            for (request, person) in [("request-1", ALMA), ("request-2", BO)] {
                let again = home.share(request, path, person).await;
                assert_eq!(code(again), "withdrawn", "step {steps}, {path}, {request}");
            }
        }
        // Another program puts a file there.
        fs::write(home.path(moved), b"new").unwrap();
        assert!(home.readers(&share.cid).is_empty(), "step {steps}");
        fs::remove_file(home.path(moved)).unwrap();
        let trash = home.call("trash", json!({ "uri": home.uri(folder) })).await;
        assert_eq!(trash["status"], "ok", "step {steps}: {trash}");
    }
    assert!(
        half > 0,
        "no stop came between the records of the two shares"
    );
}

/// Home finds the file at neither name and stops again while it ends the shares. Then
/// another program puts a file at both names. The shares end together or not at all.
#[tokio::test]
async fn shares_that_began_to_end_all_end_whatever_gets_their_name() {
    use elastos_common::durable_file::stop_after;
    let moved = "Documents/moved.txt";
    let mut ended = 0;
    for steps in 0.. {
        let (home, share) = home_that_stopped_behind_the_file(moved).await;
        let (dir, library) = (home.dir.path(), home.library());
        fs::remove_file(home.path(moved)).unwrap();
        let done = {
            let _writer = hold_writer().await;
            stop_after(steps, || person_share::finish_moves(dir, &library))
        };
        for path in [moved, FILE] {
            fs::write(home.path(path), b"new").unwrap();
        }
        reconcile_published_cids(dir);
        settle_copy_notes(dir, &home.registry).await;
        let active = person_share::all(dir, &library).unwrap().len();
        assert!(active == 0 || active == 2, "step {steps}: {active}");
        if active == 0 {
            ended += 1;
            assert!(home.readers(&share.cid).is_empty(), "step {steps}");
            for path in [moved, FILE] {
                for (request, person) in [("request-1", ALMA), ("request-2", BO)] {
                    let again = home.share(request, path, person).await;
                    assert_eq!(code(again), "withdrawn", "step {steps}, {path}, {request}");
                }
            }
        }
        if let Some(done) = done {
            assert!(done.unwrap().is_empty());
            assert_eq!(active, 0);
            break;
        }
    }
    assert!(ended > 1, "no stop came after the shares began to end");
}

/// The person is faster than the next start, and another file gets the old name. The
/// shares belong to the file that moved, and the other one is shared with nobody.
#[tokio::test]
async fn a_new_file_at_the_old_name_leaves_the_shares_to_the_file_that_moved() {
    let (moved, other) = ("Documents/moved.txt", "Pictures/contract.txt");
    for way in ["write", "create", "copy", "move"] {
        let (home, share) = home_that_stopped_behind_the_file(moved).await;
        // Another name has nothing to do with it.
        home.write(other, b"new").await;
        let (folder, other) = (home.uri("Documents"), home.uri(other));
        let data = base64::engine::general_purpose::STANDARD.encode(b"new");
        let (op, asked) = match way {
            "copy" => ("copy", json!({ "uri": other, "target_parent_uri": folder })),
            "move" => ("move", json!({ "uri": other, "target_parent_uri": folder })),
            _ => (
                "write",
                json!({ "uri": home.uri(FILE), "data": data, "create_only": way == "create" }),
            ),
        };
        let done = home.call(op, asked).await;
        assert_eq!(done["status"], "ok", "{way}: {done}");
        assert!(home.path(FILE).is_file(), "{way}");
        for start in 0..2 {
            let case = format!("{way}, {start}");
            assert!(home.stat(FILE).await["shared_with"].is_null(), "{case}");
            let mut names = home.stat(moved).await["shared_with"].clone();
            names.as_array_mut().unwrap().sort_by_key(Value::to_string);
            assert_eq!(names, json!(["Alma", "Bo"]), "{case}");
            assert_eq!(home.readers(&share.cid), [ALMA, BO], "{case}");
            settle_copy_notes(home.dir.path(), &home.registry).await;
        }
    }
}

/// The person still sees the file at its old name and stops sharing it there. Nobody
/// gets it back when Home finishes the move.
#[tokio::test]
async fn a_share_that_ends_at_the_old_name_does_not_come_back_with_the_file() {
    let moved = "Documents/moved.txt";
    for cleared in [false, true] {
        let (home, share) = match cleared {
            true => home_with_a_stopped_rename(moved).await,
            false => home_that_stopped_behind_the_file(moved).await,
        };
        assert_eq!(home.stop(FILE, ALMA).await, 1, "{cleared}");
        for _ in 0..2 {
            assert_eq!(home.readers(&share.cid), [BO], "{cleared}");
            let names = home.stat(moved).await["shared_with"].clone();
            assert_eq!(names, json!(["Bo"]), "{cleared}");
            settle_copy_notes(home.dir.path(), &home.registry).await;
        }
    }
}

/// Home stopped when one share had its record at the new name already, and cannot go on
/// now. Under the old name neither is called ended, since both come back with the file.
/// Under the new one the first ends and stays so.
#[tokio::test]
async fn a_move_that_stopped_between_two_records_calls_no_share_ended_that_comes_back() {
    let moved = "Documents/moved.txt";
    let (home, _store) = home_that_starts_again(OWNER).await;
    let dir = home.dir.path();
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    {
        let _writer = hold_writer().await;
        arm_move_gap(2);
        let (from, to) = (home.uri(FILE), home.uri(moved));
        let stopped = move_library_object_in_context(dir, &home.library(), &from, &to, None);
        assert!(stopped.is_err());
    }
    let recorded = person_share::all(dir, &home.library()).unwrap();
    assert_eq!(recorded.len(), 1);
    let first = json!(recorded[0])["person"].as_str().unwrap().to_owned();
    let second = if first == ALMA { BO } else { ALMA };
    let stop = async |path: &str, person: &str| {
        arm_move_gap(2);
        let (library, uri) = (home.library(), home.uri(path));
        person_share::stop(dir, &home.registry, &library, &uri, person).await
    };
    for (path, person) in [(FILE, first.as_str()), (FILE, second), (moved, second)] {
        let why = stop(path, person).await.unwrap_err().to_string();
        assert!(
            why.contains("still waits to follow its file"),
            "{path}: {why}"
        );
    }
    assert_eq!(stop(moved, &first).await.unwrap(), 1);
    settle_copy_notes(dir, &home.registry).await;
    assert_eq!(home.readers(&share.cid), [second]);
    assert_eq!(home.stop(FILE, &first).await, 0);
    assert_eq!(home.stop(moved, second).await, 1);
    assert!(home.readers(&share.cid).is_empty());
}

/// Home cannot finish the stopped move now, so it cannot end the share either. It does
/// not say that it did, and the person can end it when Home can go on.
#[tokio::test]
async fn a_share_that_waits_for_its_file_is_not_called_ended() {
    let moved = "Documents/moved.txt";
    for path in [moved, FILE] {
        let (home, share) = home_with_a_stopped_rename(moved).await;
        let dir = home.dir.path();
        let place = hex::encode(Sha256::digest(home.uri(moved).as_bytes()));
        let place = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/SharedWith/{place}"));
        let in_the_way = rooted_localhost_fs_path(dir, &place).unwrap();
        fs::write(&in_the_way, b"in the way").unwrap();
        let (library, uri) = (home.library(), home.uri(path));
        let stopped = person_share::stop(dir, &home.registry, &library, &uri, ALMA).await;
        assert!(stopped.is_err(), "{path}: {stopped:?}");
        // Nobody else's share holds up what the person ends here.
        let other = person_share::stop(dir, &home.registry, &library, &uri, "did:key:z6MkCy");
        assert_eq!(other.await.unwrap(), 0, "{path}");
        fs::remove_file(&in_the_way).unwrap();
        assert_eq!(home.stop(path, ALMA).await, 1, "{path}");
        settle_copy_notes(dir, &home.registry).await;
        assert_eq!(home.readers(&share.cid), [BO], "{path}");
    }
}

/// Home stopped before the file left its name, and the person gives it a third one.
/// What the first move noted takes nothing from the shares then.
#[tokio::test]
async fn a_move_that_never_began_takes_no_share_from_a_later_one() {
    let (home, _store) = home_that_starts_again(OWNER).await;
    let share = home
        .is_stopped_in_a_move("Documents/moved.txt", false)
        .await;
    let asked = json!({ "uri": home.uri(FILE), "name": "last.txt" });
    let renamed = home.call("rename", asked).await;
    assert_eq!(renamed["status"], "ok", "{renamed}");
    assert_eq!(home.readers(&share.cid), [ALMA, BO]);
    // Home finishes what stopped before it takes any file to Trash.
    let other = "Documents/other.txt";
    home.write(other, b"other").await;
    let trash = home.call("trash", json!({ "uri": home.uri(other) })).await;
    assert_eq!(trash["status"], "ok", "{trash}");
    assert_eq!(home.readers(&share.cid), [ALMA, BO]);
    assert_eq!(home.stop("Documents/last.txt", ALMA).await, 1);
}

/// A Home that stopped as soon as the file had the name `to`: the records of its
/// shares are still at the old one.
async fn home_that_stopped_behind_the_file(to: &str) -> (Home, PersonShare) {
    let (home, _store) = home_that_starts_again(OWNER).await;
    let share = home.is_stopped_in_a_move(to, true).await;
    assert!(home.path(to).is_file() && !home.path(FILE).exists());
    (home, share)
}

/// A Home that stopped while a file that two people can open got the name `to`: the
/// file is there, and only the note of the move names its shares.
async fn home_with_a_stopped_rename(to: &str) -> (Home, PersonShare) {
    let (home, _store) = home_that_starts_again(OWNER).await;
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    {
        let _writer = hold_writer().await;
        arm_move_gap(1);
        let (from, to) = (home.uri(FILE), home.uri(to));
        let stopped =
            move_library_object_in_context(home.dir.path(), &home.library(), &from, &to, None);
        let error = stopped.err().unwrap();
        assert_eq!(
            error.to_string(),
            "move publish stopped before the new record"
        );
    }
    assert!(home.path(to).is_file() && !home.path(FILE).exists());
    assert!(home.readers(&share.cid).is_empty());
    let all = person_share::all(home.dir.path(), &home.library()).unwrap();
    assert!(all.is_empty());
    (home, share)
}

/// Home stops after the store has the copy and before the record of the share. The
/// next start releases that copy, and no other one.
#[tokio::test]
async fn a_start_releases_the_copy_of_a_share_that_was_not_recorded() {
    let (home, store) = home_that_starts_again(OWNER).await;
    let dir = home.dir.path();
    home.write(FILE, b"rent").await;
    let (kept, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    // As when only the removal of the note did not reach the disk.
    let pins = home.requests("publish");
    let id = pins[0]["copy_id"].as_str().unwrap().to_string();
    arm_move_gap(1);
    assert!(home.share("request-2", FILE, BO).await.is_err());
    let notes = copy_notes(&home);
    assert_eq!(notes.len(), 1);
    let library = home.library();
    let note = |id: &str| storing_note_uri(&library, id);
    let unrecorded = notes[0].strip_suffix(".json").unwrap();
    let mut of_the_kept: Value =
        read_runtime_json_with_root_in_context(dir, &library, &note(unrecorded)).unwrap();
    of_the_kept["publication_id"] = json!(id);
    write_runtime_json_with_root_in_context(dir, &library, &note(&id), &of_the_kept).unwrap();
    // The computer left a file of its own beside the records.
    let stray = home.uri(&format!("{LIBRARY_RUNTIME_DIR}/SharedWith/.DS_Store"));
    fs::write(rooted_localhost_fs_path(dir, &stray).unwrap(), b"view").unwrap();

    settle_copy_notes(dir, &home.registry).await;
    assert!(copy_notes(&home).is_empty());
    let released = store.released.lock().unwrap().clone();
    let ids: Vec<_> = released.iter().map(|copy| copy["id"].clone()).collect();
    assert_eq!(ids, [json!(unrecorded)]);
    assert_eq!(home.readers(&kept.cid), [ALMA]);
}

#[tokio::test]
async fn a_move_that_leaves_the_file_in_place_restores_its_readers() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    let (from, to) = (home.uri(FILE), home.uri("Documents/moved.txt"));
    let _writer = hold_writer().await;
    let failed = person_share::follow_file(home.dir.path(), &home.library(), &from, &to, || {
        assert!(home.readers(&share.cid).is_empty());
        bail!("file stayed in place")
    });
    assert_eq!(failed.unwrap_err().to_string(), "file stayed in place");
    assert_eq!(home.readers(&share.cid), [ALMA, BO]);
}

#[tokio::test]
async fn a_failed_reader_restore_keeps_the_move_error() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    home.share("request-1", FILE, ALMA).await.unwrap();
    let dir = home.dir.path();
    let (from, to) = (home.uri(FILE), home.uri("Documents/moved.txt"));
    let _writer = hold_writer().await;
    let failed = person_share::follow_file(dir, &home.library(), &from, &to, || {
        break_published_index_for_test(dir);
        bail!("file stayed in place")
    });
    assert_eq!(failed.unwrap_err().to_string(), "file stayed in place");
    assert_eq!(
        person_share::of_file(dir, &home.library(), &from)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_stopped_rename_leaves_no_shares_at_the_old_name() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    let from = home.uri(FILE);
    let to = home.uri("Documents/moved.txt");
    {
        let _writer = hold_writer().await;
        arm_move_gap(1);
        let stopped =
            move_library_object_in_context(home.dir.path(), &home.library(), &from, &to, None);
        let error = stopped.err().unwrap();
        assert_eq!(
            error.to_string(),
            "move publish stopped before the new record"
        );
    }
    assert!(home.path("Documents/moved.txt").is_file());
    assert!(!home.path(FILE).exists());
    assert!(home.readers(&share.cid).is_empty());

    // The new file has none of them. They follow the one that moved.
    home.write(FILE, b"other").await;
    assert!(home.stat(FILE).await["shared_with"].is_null());
    let all = person_share::all(home.dir.path(), &home.library()).unwrap();
    assert!(all.iter().all(|share| share.object_uri == to) && all.len() == 2);
    assert_eq!(home.readers(&share.cid), [ALMA, BO]);
    let trash = home.call("trash", json!({ "uri": home.uri(FILE) })).await;
    assert_eq!(trash["status"], "ok", "{trash}");
}

#[tokio::test]
async fn a_failed_publication_move_after_rename_clears_the_person_shares() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    assert_eq!(home.publish(FILE).await["status"], "ok");
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let dir = home.dir.path();
    let (from, to) = (home.uri(FILE), home.uri("Documents/moved.txt"));
    {
        let _writer = hold_writer().await;
        arm_move_gap(1);
        let stopped = move_library_object_in_context(dir, &home.library(), &from, &to, None);
        assert_eq!(
            stopped.err().unwrap().to_string(),
            "move publish stopped before the new record"
        );
    }
    assert!(!home.path(FILE).exists());
    assert!(home.path("Documents/moved.txt").is_file());
    assert!(person_share::all(dir, &home.library()).unwrap().is_empty());
    assert!(load_published_index(dir).unwrap().people.is_empty());
    assert!(home.readers(&share.cid).is_empty());
    // The new file has no share. The one that moved has its own again.
    home.write(FILE, b"other").await;
    assert!(home.stat(FILE).await["shared_with"].is_null());
    let all = person_share::all(dir, &home.library()).unwrap();
    assert!(all.iter().all(|share| share.object_uri == to) && all.len() == 1);
    assert_eq!(home.readers(&share.cid), [ALMA]);
}

#[tokio::test]
async fn a_file_that_returns_during_startup_keeps_its_reader() {
    let (home, _store) = home_that_starts_again(OWNER).await;
    let dir = home.dir.path();
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let file = home.path(FILE);
    let aside = file.with_extension("aside");
    std::fs::rename(&file, &aside).unwrap();
    reconcile_published_cids(dir);
    assert!(home.readers(&share.cid).is_empty());
    std::fs::rename(&aside, &file).unwrap();
    settle_copy_notes(dir, &home.registry).await;
    assert_eq!(home.stat(FILE).await["shared_with"], json!(["Alma"]));
    assert_eq!(home.readers(&share.cid), [ALMA]);
}

#[tokio::test]
async fn a_restart_keeps_a_person_share_in_an_unreadable_folder() {
    use std::os::unix::fs::PermissionsExt;
    let (home, _store) = home_that_starts_again(OWNER).await;
    let dir = home.dir.path();
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let folder = home.path("Documents");
    let permissions = fs::metadata(&folder).unwrap().permissions();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    let lookup = library_file_is_there(dir, &home.uri(FILE));
    reconcile_published_cids(dir);
    let during = home.readers(&share.cid);
    let index = load_published_index(dir);
    settle_copy_notes(dir, &home.registry).await;
    let after = home.readers(&share.cid);
    std::fs::set_permissions(&folder, permissions).unwrap();
    assert_eq!(
        lookup
            .unwrap_err()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(index.unwrap().people.len(), 1);
    assert!(during.is_empty() && after.is_empty());
    assert_eq!(home.stat(FILE).await["shared_with"], json!(["Alma"]));
    assert_eq!(home.readers(&share.cid), [ALMA]);
}

#[tokio::test]
async fn a_restart_ends_only_the_shares_whose_file_is_gone() {
    let (home, _store) = home_that_starts_again(OWNER).await;
    let dir = home.dir.path();
    let other = "Documents/other.txt";
    home.write(FILE, b"rent").await;
    home.write(other, b"kept").await;
    let (gone, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let (kept, _) = home.share("request-2", other, BO).await.unwrap();
    std::fs::rename(home.path(FILE), home.path("Documents/moved.txt")).unwrap();
    reconcile_published_cids(dir);
    let index = load_published_index(dir).unwrap();
    assert_eq!(index.people.len(), 1);
    assert_eq!(home.readers(&kept.cid), [BO]);
    settle_copy_notes(dir, &home.registry).await;

    home.write(FILE, b"other").await;
    reconcile_published_cids(dir);
    assert_eq!(home.readers(&kept.cid), [BO]);
    assert!(home.readers(&gone.cid).is_empty());
    assert!(home.stat(FILE).await["shared_with"].is_null());
    let trash = home.call("trash", json!({ "uri": home.uri(FILE) })).await;
    assert_eq!(trash["status"], "ok", "{trash}");
}

#[tokio::test]
async fn a_move_waits_for_the_index_and_a_share_without_a_record_ends() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let (dir, library) = (home.dir.path(), home.library());
    let moved = home.uri("Documents/moved.txt");
    // Another process is changing the index: the move waits for it, so that it
    // writes nothing back that has just ended.
    let index = || fs::read_to_string(published_index_path(dir)).unwrap();
    let before = index();
    let other = hold_published_index(dir).unwrap();
    std::thread::scope(|scope| {
        let (done, moves) = std::sync::mpsc::channel();
        let (library, from, to) = (&library, home.uri(FILE), &moved);
        scope.spawn(move || {
            person_share::follow_file(dir, library, &from, to, || Ok(())).unwrap();
            done.send(()).unwrap();
        });
        let early = moves.recv_timeout(std::time::Duration::from_millis(300));
        let unchanged = index() == before;
        drop(other);
        assert!(early.is_err() && unchanged, "the move did not wait");
        moves.recv().unwrap();
    });
    assert!(index().contains("Documents/moved.txt"), "{}", index());
    let at = |uri: &str| rooted_localhost_fs_path(dir, uri).unwrap();
    std::fs::rename(at(&home.uri(FILE)), at(&moved)).unwrap();
    assert_eq!(home.readers(&share.cid), [ALMA]);

    arm_move_gap(1);
    let last = home.uri("Documents/last.txt");
    assert!(person_share::follow_file(dir, &library, &moved, &last, || Ok(())).is_err());
    assert!(person_share::all(dir, &library).unwrap().is_empty());
    assert!(home.readers(&share.cid).is_empty(), "nobody could end it");
}

#[tokio::test]
async fn the_index_comes_from_the_records_alone() {
    let home = home(OWNER).await;
    let dir = home.dir.path();
    crate::collaboration_discovery_runtime::tests::fixture_passkey_proof_binding(
        dir,
        home.principal,
        "owner",
    );
    home.write(FILE, b"rent").await;
    home.write("Documents/other.txt", b"other").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let (ended, _) = home
        .share("request-2", "Documents/other.txt", ALMA)
        .await
        .unwrap();
    home.stop("Documents/other.txt", ALMA).await;
    let index = published_index_path(dir);
    let kept = fs::read_to_string(&index).unwrap();
    // The plain index does not say who the contact is.
    assert!(!kept.contains(ALMA) && !kept.contains("Alma"), "{kept}");

    fs::remove_file(&index).unwrap();
    assert!(home.readers(&share.cid).is_empty());
    reconcile_published_cids(dir);
    assert_eq!(home.readers(&share.cid), [ALMA]);
    assert!(home.readers(&ended.cid).is_empty());
    assert!(published_cids(dir).unwrap().contains(&share.cid));
}

/// The other people of this Home never read a file that one of them shares, also
/// when the share has ended, and when an earlier version made it.
#[tokio::test]
async fn a_shared_file_is_here_for_its_owner_and_for_nobody_else_on_this_home() {
    let home = home(OWNER).await;
    let dir = home.dir.path();
    crate::collaboration_discovery_runtime::tests::fixture_passkey_proof_binding(
        dir,
        home.principal,
        "owner",
    );
    home.write(FILE, b"rent").await;
    home.write("Pictures/sea.png", b"sea").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    let published = home.publish("Pictures/sea.png").await;
    let picture = published["data"]["cid"].as_str().unwrap().to_owned();
    let only_mine = |when: &str| {
        for cid in [&share.cid, &picture] {
            let may = |person| may_read_here(dir, cid, person);
            assert_eq!(may(home.principal), Some(true), "{when}");
            assert_eq!(may("person:local:other"), Some(false), "{when}");
        }
    };
    only_mine("shared");

    // As an earlier version left the index.
    let path = published_index_path(dir);
    let mut index: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    index.as_object_mut().unwrap().remove("kept_for").unwrap();
    fs::write(&path, index.to_string()).unwrap();
    only_mine("before the next start");
    reconcile_published_cids(dir);
    let noted: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(noted["kept_for"].as_object().unwrap().len(), 2, "{noted}");

    home.stop(FILE, ALMA).await;
    let gone = json!({ "uri": home.uri("Pictures/sea.png") });
    assert_eq!(home.call("unpublish", gone).await["status"], "ok");
    only_mine("no longer shared");
    reconcile_published_cids(dir);
    only_mine("after another start");
}

/// Home notes for whom a file is here as long as a copy of it is here, and no
/// longer: the notes do not pile up with every share.
#[tokio::test]
async fn the_note_of_a_shared_file_goes_with_its_last_copy() {
    const GUEST: &str = "person:local:guest";
    let home = home_with_copies().await;
    let dir = home.dir.path();
    home.write(FILE, b"rent").await;
    let (share, _) = home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    let came = async { Ok(crate::content::SharedContentGet::Local) };
    let came = store_for_person(dir, &share.cid, GUEST, came).await;
    came.unwrap();
    let still_noted = |when: &str| {
        let may = |person| may_read_here(dir, &share.cid, person);
        assert_eq!(may(home.principal), Some(true), "{when}");
        assert_eq!(may(GUEST), Some(true), "{when}");
        assert_eq!(may("person:local:other"), Some(false), "{when}");
    };
    still_noted("shared");
    assert_eq!(home.stop(FILE, ALMA).await, 1);
    still_noted("one copy is left");
    home.content.down.store(true, Ordering::SeqCst);
    assert_eq!(home.stop(FILE, BO).await, 1);
    still_noted("nobody knows whether the copy went");
    home.content.down.store(false, Ordering::SeqCst);
    home.stop(FILE, BO).await;
    assert!(load_published_index(dir).unwrap().kept_for.is_empty());
}

#[tokio::test]
async fn a_stop_between_the_record_and_the_index_serves_nothing() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    arm_move_gap(2);
    assert!(home.share("request-1", FILE, ALMA).await.is_err());
    let shares = person_share::of_file(home.dir.path(), &home.library(), &home.uri(FILE)).unwrap();
    assert_eq!(shares.len(), 1, "the owner sees it and can end it");
    assert!(home.readers(&shares[0].cid).is_empty());
}

#[tokio::test]
async fn what_cannot_be_shared_says_why() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    home.write("Documents/empty.txt", b"").await;
    let large = vec![7; LIBRARY_PUBLISH_MAX_BYTES as usize + 1];
    home.write("Documents/film.bin", &large).await;
    for (path, why) in [
        ("Documents", "unsupported"),
        ("Documents/empty.txt", "empty_file"),
        ("Documents/film.bin", "too_large"),
        ("Documents/nothing.txt", "not_found"),
        (".AppData/secret.txt", "unsupported"),
    ] {
        assert_eq!(
            code(home.share("request-1", path, ALMA).await),
            why,
            "{path}"
        );
    }
    assert!(home.requests("publish").is_empty());

    // A Home that answers every reader cannot keep a file for one person.
    let marker = elastos_common::localhost::publisher_install_script_path(home.dir.path());
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(marker, b"#!/bin/sh\n").unwrap();
    assert_eq!(
        code(home.share("request-1", FILE, ALMA).await),
        "for_everybody"
    );
}

#[tokio::test]
async fn a_publication_is_repaired_and_ends_also_when_its_file_is_gone() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    let published = home.publish(FILE).await;
    let cid = published["data"]["cid"].as_str().unwrap();
    let bytes = fs::read(home.path(FILE)).unwrap();
    for (op, served) in [("repair", true), ("unpublish", false)] {
        fs::remove_file(home.path(FILE)).unwrap();
        let done = home.call(op, json!({ "uri": home.uri(FILE) })).await;
        assert_eq!(done["status"], "ok", "{op}: {done}");
        assert!(done["data"]["object"].is_null(), "{op}: {done}");
        // Nobody gets it while its file is gone, whatever its record says.
        let audience = || published_cid_audience(home.dir.path(), cid);
        assert!(audience().is_none(), "{op}");
        fs::write(home.path(FILE), &bytes).unwrap();
        assert_eq!(audience().is_some(), served, "{op}");
    }
}

#[tokio::test]
async fn everything_shared_stands_in_one_list() {
    let home = home(OWNER).await;
    home.write(FILE, b"rent").await;
    home.write("Pictures/sea.png", b"sea").await;
    home.share("request-1", FILE, ALMA).await.unwrap();
    home.share("request-2", FILE, BO).await.unwrap();
    assert_eq!(home.publish("Pictures/sea.png").await["status"], "ok");
    // Somebody took the file away without Home. The share is still listed.
    fs::remove_file(home.path(FILE)).unwrap();
    let mut files = person_share::everything_shared(home.dir.path(), &home.library()).unwrap();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let lines: Vec<_> = (files.iter())
        .map(|file| {
            (
                file.name.as_str(),
                file.here,
                file.for_all_contacts,
                file.people.len(),
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("contract.txt", false, false, 2),
            ("sea.png", true, true, 0)
        ]
    );
    assert_eq!(home.stop(FILE, ALMA).await, 1, "and it still ends");
}
