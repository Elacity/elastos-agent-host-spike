use super::*;
use elastos_photo::{Fit, Picture};
use zeroize::Zeroizing;

const PERSON: &str = "did:key:z6MkPhotoOwner";
const PHRASE: &str = "test Home passphrase";
/// Far more than any of this takes; a test that waits this long is stuck.
const STUCK: Duration = Duration::from_secs(120);

/// A Home with one person, whose files are locked with a key.
struct Home {
    dir: tempfile::TempDir,
    root: String,
}

impl Home {
    fn new(has_key: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        crate::auth::store_test_human_principal(dir.path(), PERSON);
        if has_key {
            crate::HomeKeyVault::unlock_with_kek(dir.path(), Zeroizing::new(PHRASE.to_string()))
                .unwrap();
            crate::auth::store_test_principal_root_protection(dir.path(), PERSON);
        }
        let context = LibraryContext::existing(dir.path(), PERSON).unwrap();
        let root = context.root().to_string();
        Self { dir, root }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn uri(&self, place: &str) -> String {
        format!("{}/{place}", self.root)
    }

    fn on_disk(&self, place: &str) -> PathBuf {
        rooted_localhost_fs_path(self.path(), &self.uri(place)).unwrap()
    }

    fn put(&self, place: &str, bytes: &[u8]) {
        let uri = self.uri(place);
        handle_library_upload_bytes(self.path(), PERSON, &uri, None, None, bytes).unwrap();
    }

    /// An operation of Library, by the way that an app takes.
    async fn ask(&self, op: &str, mut request: Value) -> Value {
        request["op"] = op.into();
        request["principal_id"] = PERSON.into();
        let provider = ObjectProvider::new(self.path().to_path_buf(), Weak::new());
        let answer = provider.send_raw(&request).await.unwrap();
        assert_eq!(answer["status"], "ok", "{op}: {answer}");
        answer["data"].clone()
    }

    /// Waits until Home has looked at everything that is new, and no photo waits
    /// for its picture, one piece of news after the other.
    async fn settled(&self) -> Value {
        let work = async {
            let mut since = None;
            loop {
                let sums = months(self.path(), PERSON, since).await.unwrap();
                let shelf = known(self.path(), PERSON).unwrap();
                // A look that is on its way may find more, or nothing, which is
                // no news.
                while shelf.again.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
                drop(shelf.tree.lock().await);
                let told = *shelf.news.borrow();
                let quiet = {
                    let book = locked(&shelf.book);
                    told == (book.version, book.made) && !book.photos.values().any(Photo::waits)
                };
                if quiet && !shelf.again.load(Ordering::Acquire) {
                    return months(self.path(), PERSON, None).await.unwrap();
                }
                since = Some((sums["at"].as_u64().unwrap(), sums["made"].as_u64().unwrap()));
            }
        };
        tokio::time::timeout(STUCK, work)
            .await
            .expect("photos never settled")
    }

    async fn photos(&self) -> (Vec<Value>, Pictures) {
        let (part, pictures) = part(self.path(), PERSON, None, 0, 100).await.unwrap();
        (part["photos"].as_array().unwrap().clone(), pictures)
    }

    async fn picture(&self, place: &str) -> Option<Jpeg> {
        let (_, pictures) = named(self.path(), PERSON, vec![self.uri(place)])
            .await
            .unwrap();
        pictures.into_iter().next().flatten()
    }

    /// Every file of small pictures, opened: which photos are in it.
    fn kept(&self) -> Vec<Id> {
        let shelf = open(self.path(), PERSON).unwrap();
        let context = LibraryContext::existing(self.path(), PERSON).unwrap();
        let mut ids = Vec::new();
        for number in shelf.packs_on_disk() {
            let bytes = shelf.read(&context, &format!("{number}.pack")).unwrap();
            ids.extend(read_pack(&bytes).unwrap().into_iter().map(|one| one.0));
        }
        ids.sort();
        ids
    }
}

/// A photo of 240 by 180 points in one colour, with a brighter left edge.
fn photo(colour: [u8; 3]) -> Vec<u8> {
    let points = (0..240 * 180).flat_map(|at| if at % 240 < 60 { [250; 3] } else { colour });
    Picture::from_rgb(240, 180, points.collect())
        .unwrap()
        .to_jpeg(90)
}

/// The same photo with the note of a camera.
fn taken(photo: &[u8], turn: u8, time: &str) -> Vec<u8> {
    let mut note = b"Exif\0\0MM\x00\x2A\x00\x00\x00\x08\x00\x02".to_vec();
    note.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, turn, 0, 0]);
    note.extend([0x87, 0x69, 0, 4, 0, 0, 0, 1, 0, 0, 0, 38, 0, 0, 0, 0]);
    note.extend([0, 1, 0x90, 0x03, 0, 2, 0, 0, 0, 20, 0, 0, 0, 56, 0, 0, 0, 0]);
    note.extend(time.bytes().chain([0]));
    let mut file = vec![0xFF, 0xD8, 0xFF, 0xE1];
    file.extend((note.len() as u16 + 2).to_be_bytes());
    file.extend(note);
    file.extend(&photo[2..]);
    file
}

fn colour_at(jpeg: &[u8], x: usize, y: usize) -> [u8; 3] {
    let all = Fit {
        short: 1000,
        long: 1000,
    };
    let picture = elastos_photo::picture(jpeg, all).unwrap();
    picture.rgb[(y * picture.width + x) * 3..][..3]
        .try_into()
        .unwrap()
}

fn near(one: [u8; 3], other: [u8; 3]) -> bool {
    one.iter()
        .zip(other)
        .all(|(one, other)| one.abs_diff(other) < 12)
}

#[tokio::test]
async fn photos_stand_by_month_with_a_small_picture_each() {
    let home = Home::new(true);
    home.put(
        "Pictures/IMG_1.jpg",
        &taken(&photo([200, 30, 30]), 6, "2026:12:24 11:10:05"),
    );
    home.put(
        "Pictures/IMG_2.jpg",
        &taken(&photo([30, 200, 30]), 1, "2026:12:01 08:00:00"),
    );
    home.put("Downloads/IMG-20260812-WA0001.jpg", &photo([30, 30, 200]));
    home.put("Documents/notes.txt", b"no photo");
    home.put(
        "Pictures/sign.jpg",
        &Picture::from_rgb(16, 16, vec![9; 768]).unwrap().to_jpeg(80),
    );
    let sums = home.settled().await;
    assert_eq!(sums["months"], json!([["2026-12", 2], ["2026-08", 1]]));
    assert_eq!((&sums["total"], &sums["waiting"]), (&json!(3), &json!(0)));
    let (rows, pictures) = home.photos().await;
    let names: Vec<&str> = rows
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["IMG_1.jpg", "IMG_2.jpg", "IMG-20260812-WA0001.jpg"]);
    // The first one was taken with the camera held upright.
    let first = &rows[0];
    assert_eq!(
        (&first["width"], &first["height"]),
        (&json!(180), &json!(240))
    );
    assert_eq!(
        (&first["shown"], &first["sure"]),
        (&json!("whole"), &json!(true))
    );
    assert_eq!(
        (&first["can_turn"], &rows[2]["sure"]),
        (&json!(true), &json!(false))
    );
    let small = pictures[0].as_ref().unwrap();
    assert!(
        near(colour_at(small, 90, 20), [250; 3]),
        "the left edge is on top"
    );
    assert!(near(colour_at(small, 90, 200), [200, 30, 30]));
    assert!(near(
        colour_at(pictures[2].as_ref().unwrap(), 200, 90),
        [30, 30, 200]
    ));

    // On the disk nobody finds a picture, a name or a day.
    let shelf = known(home.path(), PERSON).unwrap();
    shelf.save(true).unwrap();
    let folder = home.on_disk(PLACE);
    let mut files = 0;
    for file in std::fs::read_dir(folder).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        let holds = |what: &[u8]| bytes.windows(what.len()).any(|part| part == what);
        assert!(!holds(b"JFIF") && !holds(b"IMG_") && !holds(b"\"whole\""));
        assert!(holds(b"elastos.principal-root.object/v1"));
        files += 1;
    }
    assert_eq!(files, 2, "one list and one file of pictures");
}

#[tokio::test]
async fn a_camera_without_the_time_is_not_believed() {
    let home = Home::new(true);
    for (day, time) in [
        ("20260812", "1980:01:01 00:00:00"),
        ("20260813", "2199:01:01 00:00:00"),
    ] {
        let photo = taken(&photo([200, 30, 30]), 1, time);
        home.put(&format!("Pictures/IMG-{day}-WA0001.jpg"), &photo);
    }
    assert_eq!(home.settled().await["months"], json!([["2026-08", 2]]));
    let (rows, _) = home.photos().await;
    assert!(rows.iter().all(|row| row["sure"] == false));
}

#[tokio::test]
async fn the_picture_goes_with_the_photo() {
    let home = Home::new(true);
    for (name, colour) in [
        ("a", [200, 30, 30]),
        ("b", [30, 200, 30]),
        ("c", [30, 30, 200]),
    ] {
        home.put(&format!("Pictures/{name}.jpg"), &photo(colour));
    }
    home.put("Pictures/copy of c.jpg", &photo([30, 30, 200]));
    home.settled().await;
    assert_eq!(home.kept().len(), 3, "two copies share one picture");

    // In Trash the photo is still there, and so is its picture.
    home.ask("trash", json!({"uri": home.uri("Pictures/a.jpg")}))
        .await;
    assert_eq!(home.settled().await["total"], 3);
    assert!(home.picture(".Trash/a.jpg").await.is_some());
    home.ask("trash", json!({"uri": home.uri("Pictures/c.jpg")}))
        .await;

    let gone = home
        .ask(
            "delete_permanently",
            json!({"uri": home.uri(".Trash/a.jpg")}),
        )
        .await;
    assert_eq!(gone["deleted_uri"], home.uri(".Trash/a.jpg"));
    let left = home.kept();
    assert_eq!(left.len(), 2);
    let id = |colour| hex::encode(&Sha256::digest(photo(colour))[..16]);
    assert!(!left.contains(&id([200, 30, 30])));

    // The copy in Pictures keeps the picture that both had.
    home.ask("empty_trash", json!({})).await;
    assert_eq!(home.kept(), left);
    assert!(home.picture("Pictures/copy of c.jpg").await.is_some());
    home.settled().await;

    // Taken away by another program, with Home's list as the only trace.
    std::fs::remove_file(home.on_disk("Pictures/copy of c.jpg")).unwrap();
    known(home.path(), PERSON)
        .unwrap()
        .look_once()
        .await
        .unwrap();
    assert_eq!(home.kept(), [id([30, 200, 30])]);
}

/// A stop between the two steps leaves a photo without its picture, never a
/// picture without its photo.
#[tokio::test]
async fn the_picture_goes_before_the_photo() {
    let home = Home::new(true);
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    home.settled().await;
    home.ask("trash", json!({"uri": home.uri("Pictures/a.jpg")}))
        .await;
    // A new start of Home: nothing is in memory.
    forget(home.path());
    let delete = ObjectProviderRequest::DeletePermanently {
        principal_id: PERSON.to_string(),
        uri: home.uri(".Trash/a.jpg"),
        if_revision: None,
    };
    let following = Following::begin(home.path(), &delete).await;
    assert!(home.on_disk(".Trash/a.jpg").exists());
    assert_eq!(home.kept(), Vec::<Id>::new());
    // Library refused after all: the picture is made again.
    following.end(None).await;
    home.settled().await;
    assert!(home.picture(".Trash/a.jpg").await.is_some());
}

/// A folder names a photo as soon as it is in it.
#[tokio::test]
async fn a_photo_that_came_a_moment_ago_is_known() {
    let home = Home::new(true);
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    home.settled().await;
    home.put("Pictures/b.jpg", &photo([30, 200, 30]));
    let names = vec![home.uri("Pictures/b.jpg"), home.uri("Pictures/no.jpg")];
    let (part, _) = named(home.path(), PERSON, names).await.unwrap();
    let rows = part["photos"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "b.jpg");
    home.settled().await;
    assert!(home.picture("Pictures/b.jpg").await.is_some());
}

#[tokio::test]
async fn a_moved_photo_keeps_its_picture() {
    let home = Home::new(true);
    home.put("Pictures/Trip/a.jpg", &photo([200, 30, 30]));
    home.put("Pictures/Trip 2/b.jpg", &photo([30, 200, 30]));
    let made = home.settled().await["made"].clone();
    let before = home.picture("Pictures/Trip/a.jpg").await.unwrap();
    home.ask(
        "rename",
        json!({"uri": home.uri("Pictures/Trip"), "name": "Summer"}),
    )
    .await;
    let (rows, _) = home.photos().await;
    let ids: BTreeSet<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    let (here, there) = (
        home.uri("Pictures/Summer/a.jpg"),
        home.uri("Pictures/Trip 2/b.jpg"),
    );
    assert_eq!(ids, BTreeSet::from([here.as_str(), there.as_str()]));
    assert_eq!(
        home.picture("Pictures/Summer/a.jpg").await,
        Some(before.clone())
    );
    // Neither the move nor the way back out of Trash reads a photo again.
    home.ask("trash", json!({"uri": home.uri("Pictures/Summer")}))
        .await;
    home.ask("restore", json!({"uri": home.uri(".Trash/Summer")}))
        .await;
    assert_eq!(home.settled().await["made"], made);
    assert_eq!(home.picture("Pictures/Summer/a.jpg").await, Some(before));
    // Under another kind of name it is no photo, and its picture goes.
    home.ask("rename", json!({"uri": here, "name": "a.txt"}))
        .await;
    assert_eq!(home.kept().len(), 1);
}

/// In an installed Home a program of its own moves and deletes the files. Home
/// sends it the request, and looks after the pictures before and after.
#[tokio::test]
async fn the_pictures_follow_the_file_helper_too() {
    let home = Home::new(true);
    let helper = |op: &str, mut request: Value| {
        request["op"] = op.into();
        request["principal_id"] = PERSON.into();
        let dir = home.path();
        async move {
            let following = Following::asked(dir, &request).await;
            assert!(following.is_some());
            let answer = admitted_local_request(dir, &request);
            assert_eq!(answer["status"], "ok", "{answer}");
            end(following, &Ok(answer)).await;
        }
    };
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    let made = home.settled().await["made"].clone();
    let before = home.picture("Pictures/a.jpg").await;
    assert!(before.is_some());
    helper(
        "rename",
        json!({"uri": home.uri("Pictures/a.jpg"), "name": "b.jpg"}),
    )
    .await;
    assert_eq!(home.settled().await["made"], made);
    assert_eq!(home.picture("Pictures/b.jpg").await, before);

    let data = base64::engine::general_purpose::STANDARD.encode(photo([30, 30, 200]));
    helper(
        "write",
        json!({"uri": home.uri("Pictures/b.jpg"), "data": data}),
    )
    .await;
    home.settled().await;
    let new = home.picture("Pictures/b.jpg").await.unwrap();
    assert!(near(colour_at(&new, 200, 90), [30, 30, 200]));

    helper("trash", json!({"uri": home.uri("Pictures/b.jpg")})).await;
    assert_eq!(home.kept().len(), 1);
    helper("empty_trash", json!({})).await;
    assert_eq!(home.kept(), Vec::<Id>::new());
}

#[tokio::test]
async fn a_locked_home_has_no_photos() {
    let home = Home::new(true);
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    home.settled().await;
    known(home.path(), PERSON).unwrap().save(true).unwrap();
    // A page that waits for news hears of the lock.
    let sums = home.settled().await;
    let since = (sums["at"].as_u64().unwrap(), sums["made"].as_u64().unwrap());
    let (dir, shelf) = (
        home.path().to_path_buf(),
        known(home.path(), PERSON).unwrap(),
    );
    let waits = tokio::spawn(async move { months(&dir, PERSON, Some(since)).await });
    while shelf.news.receiver_count() == 0 {
        tokio::task::yield_now().await;
    }
    crate::HomeKeyVault::lock(home.path());
    let is_locked = |error: anyhow::Error| error.is::<crate::home_key_custody::HomeLockedError>();
    assert!(is_locked(waits.await.unwrap().unwrap_err()));

    assert!(known(home.path(), PERSON).is_none());
    assert!(
        locked(&shelf.book).photos.is_empty(),
        "nothing stays in memory"
    );
    assert!(is_locked(
        months(home.path(), PERSON, None).await.unwrap_err()
    ));
    let one = vec![home.uri("Pictures/a.jpg")];
    assert!(is_locked(
        named(home.path(), PERSON, one).await.unwrap_err()
    ));
    assert!(large(home.path(), PERSON, &home.uri("Pictures/a.jpg"))
        .await
        .is_err());

    // The same photos are there again, and none is read a second time.
    crate::HomeKeyVault::unlock_with_kek(home.path(), Zeroizing::new(PHRASE.to_string())).unwrap();
    let sums = home.settled().await;
    assert_eq!((&sums["total"], &sums["made"]), (&json!(1), &json!(0)));
    assert!(home.picture("Pictures/a.jpg").await.is_some());
}

#[tokio::test]
async fn broken_pictures_are_made_again() {
    let home = Home::new(true);
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    home.settled().await;
    let shelf = known(home.path(), PERSON).unwrap();
    shelf.save(true).unwrap();
    for broken in ["0.pack", LIST] {
        forget(home.path());
        std::fs::write(home.on_disk(&format!("{PLACE}/{broken}")), b"rust").unwrap();
        home.settled().await;
        assert!(home.picture("Pictures/a.jpg").await.is_some(), "{broken}");
        known(home.path(), PERSON).unwrap().save(true).unwrap();
        assert_eq!(home.kept().len(), 1, "{broken}");
    }
}

#[tokio::test]
async fn without_a_key_nothing_is_written() {
    let home = Home::new(false);
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    home.settled().await;
    known(home.path(), PERSON).unwrap().save(true).unwrap();
    assert!(home.picture("Pictures/a.jpg").await.is_some());
    assert!(!home.on_disk(PLACE).exists());
    home.ask("trash", json!({"uri": home.uri("Pictures/a.jpg")}))
        .await;
    home.ask("empty_trash", json!({})).await;
    let shelf = known(home.path(), PERSON).unwrap();
    assert!(locked(&shelf.book).open.pictures.is_empty());
}

#[tokio::test]
async fn a_file_that_is_no_photo_is_said_to_be_none() {
    let home = Home::new(true);
    let whole = photo([200, 30, 30]);
    home.put("Pictures/half.jpg", &whole[..whole.len() * 3 / 4]);
    home.put("Pictures/head.jpg", &whole[..60]);
    home.put("Pictures/words.jpg", b"these are words");
    home.put("Pictures/good.jpg", &photo([30, 200, 30]));
    home.settled().await;
    let (rows, pictures) = home.photos().await;
    let shown: BTreeMap<&str, (&str, bool)> = rows
        .iter()
        .zip(&pictures)
        .map(|(row, picture)| {
            let (name, shown) = (
                row["name"].as_str().unwrap(),
                row["shown"].as_str().unwrap(),
            );
            (name, (shown, picture.is_some()))
        })
        .collect();
    let want = [
        ("good.jpg", ("whole", true)),
        ("half.jpg", ("part", true)),
        ("head.jpg", ("damaged", false)),
        ("words.jpg", ("other-kind", false)),
    ];
    assert_eq!(shown, BTreeMap::from(want));
    // The file itself stays as it is and can be taken out.
    let (_, bytes) = large(home.path(), PERSON, &home.uri("Pictures/head.jpg"))
        .await
        .unwrap();
    assert_eq!(bytes, whole[..60]);
}

#[tokio::test]
async fn a_turned_photo_stays_the_same_file() {
    let home = Home::new(true);
    let before = taken(&photo([200, 30, 30]), 1, "2026:12:24 11:10:05");
    home.put("Pictures/a.jpg", &before);
    home.settled().await;
    let uri = home.uri("Pictures/a.jpg");
    let row = turn(home.path(), PERSON, &uri, 1).await.unwrap();
    assert_eq!((&row["width"], &row["height"]), (&json!(180), &json!(240)));
    let small = home.picture("Pictures/a.jpg").await.unwrap();
    assert!(near(colour_at(&small, 90, 20), [250; 3]));
    assert_eq!(home.kept().len(), 1, "the picture of the old turn is gone");
    let made = home.settled().await["made"].clone();
    let (_, after) = large(home.path(), PERSON, &uri).await.unwrap();
    let changed = before
        .iter()
        .zip(&after)
        .filter(|(old, new)| old != new)
        .count();
    assert_eq!((after.len(), changed), (before.len(), 1));
    known(home.path(), PERSON)
        .unwrap()
        .look_once()
        .await
        .unwrap();
    assert_eq!(
        home.settled().await["made"],
        made,
        "and it is not read again"
    );
    turn(home.path(), PERSON, &uri, 3).await.unwrap();
    assert_eq!(large(home.path(), PERSON, &uri).await.unwrap().1, before);

    // A reader that ended while it waited is replaced, and nobody notices.
    let mut ended = Reader::start().await.unwrap();
    ended.end_for_test().await;
    *DESK.lock().await = Some((ended, Instant::now()));
    turn(home.path(), PERSON, &uri, 2).await.unwrap();

    let points = vec![90; 240 * 180 * 3];
    home.put("Pictures/b.gif", b"GIF89a");
    home.put("Pictures/c.png", &points);
    home.settled().await;
    for place in ["Pictures/b.gif", "Pictures/c.png"] {
        let refused = turn(home.path(), PERSON, &home.uri(place), 1)
            .await
            .unwrap_err();
        assert_eq!(
            refused.downcast_ref(),
            Some(&Refused::CannotTurn),
            "{place}"
        );
    }
    let gone = turn(home.path(), PERSON, &home.uri("Pictures/no.jpg"), 1).await;
    assert_eq!(gone.unwrap_err().downcast_ref(), Some(&Refused::NotFound));
}

/// More photos than one file of pictures holds, changed while Home works.
#[tokio::test]
async fn many_photos_share_a_few_files() {
    let home = Home::new(true);
    for nth in 0..TOGETHER as u8 + 6 {
        home.put(
            &format!("Pictures/{nth:03}.jpg"),
            &photo([nth, 100, 3 * nth]),
        );
    }
    home.settled().await;
    let shelf = known(home.path(), PERSON).unwrap();
    shelf.save(true).unwrap();
    assert_eq!(shelf.packs_on_disk().len(), 2);
    assert_eq!(home.kept().len(), TOGETHER + 6);
    // A file saved in place of another one gets a picture of its own.
    let old = home.picture("Pictures/010.jpg").await.unwrap();
    let uri = home.uri("Pictures/010.jpg");
    let data = base64::engine::general_purpose::STANDARD.encode(photo([250, 250, 0]));
    home.ask("write", json!({"uri": uri, "data": data})).await;
    home.settled().await;
    let new = home.picture("Pictures/010.jpg").await.unwrap();
    assert!(old != new && near(colour_at(&new, 200, 90), [250, 250, 0]));
    assert_eq!(home.kept().len(), TOGETHER + 6);

    // A file of pictures that rusts while Home runs: its photos are read again.
    let shelf = known(home.path(), PERSON).unwrap();
    let mut in_it = locked(&shelf.book).photos.clone();
    in_it.retain(|_, photo| photo.pack == Some(0));
    let (place, _) = in_it.first_key_value().unwrap();
    let before = home.picture(place).await;
    assert!(before.is_some());
    std::fs::write(home.on_disk(&format!("{PLACE}/0.pack")), b"rust").unwrap();
    assert!(home.picture(place).await.is_none());
    home.settled().await;
    assert_eq!(home.picture(place).await, before);
    // Every other photo of that file has its picture again too.
    assert_eq!(home.kept().len(), TOGETHER + 6);

    // A page asks with the version it knows.
    let sums = home.settled().await;
    let at = sums["at"].as_u64();
    let (some, _) = part(home.path(), PERSON, at, 60, 5).await.unwrap();
    assert_eq!(some["photos"].as_array().unwrap().len(), 5);
    let first = some["photos"][0]["id"].as_str().unwrap();
    let place = place_in_order(home.path(), PERSON, first).await.unwrap();
    assert_eq!((Some(place.0), place.1), (at, Some(60)));
    home.ask("trash", json!({"uri": uri})).await;
    let late = part(home.path(), PERSON, at, 60, 5).await.unwrap_err();
    assert_eq!(late.downcast_ref(), Some(&Refused::Changed));
}

/// A page that shows such a photo does not read its whole file at each look.
#[tokio::test]
async fn a_photo_that_was_never_read_is_not_read_for_its_revision() {
    let home = Home::new(true);
    home.put("Pictures/a.jpg", &photo([200, 30, 30]));
    // Half of a sealed file cannot be opened.
    let sealed = std::fs::read(home.on_disk("Pictures/a.jpg")).unwrap();
    let half = &sealed[..sealed.len() / 2];
    std::fs::write(home.on_disk("Pictures/broken.jpg"), half).unwrap();
    // It takes no room on the disk: only its length counts.
    let large = std::fs::File::create(home.on_disk("Pictures/large.jpg")).unwrap();
    large.set_len(2 * LARGEST as u64).unwrap();
    home.settled().await;
    let shelf = known(home.path(), PERSON).unwrap();
    let mut book = locked(&shelf.book);
    for (name, shown) in [("broken", Shown::Damaged), ("large", Shown::TooLarge)] {
        let photo = &book.photos[&format!("Pictures/{name}.jpg")];
        assert_eq!(photo.about.shown, shown, "{name}");
        assert!(
            photo.revision.is_empty() && photo.listed("Pictures"),
            "{name}"
        );
        assert!(!photo.lacks_its_revision(), "{name}");
    }
    // One of an older list was read, and gets its revision.
    let photo = book.photos.get_mut("Pictures/a.jpg").unwrap();
    assert!(!photo.lacks_its_revision());
    photo.revision.clear();
    assert!(photo.lacks_its_revision());
}

#[tokio::test]
async fn an_old_thumbnail_never_borrows_a_replacement_revision() {
    let home = Home::new(false);
    let place = "Pictures/a.jpg";
    let original = photo([200, 30, 30]);
    home.put(place, &original);
    home.settled().await;
    let shelf = known(home.path(), PERSON).unwrap();
    let places = [place.to_string()];
    let (before, _) = shelf.rows(&places).unwrap();
    assert!(before[0]["revision"].is_string());
    // An older index kept only the picture identifier.
    locked(&shelf.book)
        .photos
        .get_mut(place)
        .unwrap()
        .revision
        .clear();
    std::fs::write(home.on_disk(place), photo([30, 30, 200])).unwrap();
    let (rows, pictures) = shelf.rows(&places).unwrap();
    assert!(pictures[0].is_some());
    assert_eq!(rows[0]["mark"], before[0]["mark"]);
    assert!(rows[0]["revision"].is_null());
    std::fs::write(home.on_disk(place), original).unwrap();
    let (same, _) = shelf.rows(&places).unwrap();
    assert_eq!(same[0]["revision"], before[0]["revision"]);
}

#[tokio::test]
async fn a_photo_row_carries_the_file_revision_so_a_replaced_photo_is_not_trashed() {
    let home = Home::new(true);
    let first = photo([200, 30, 30]);
    let second = photo([30, 30, 200]);
    home.put("Pictures/a.jpg", &first);
    home.settled().await;
    let (rows, _) = home.photos().await;
    let old_rev = rows[0]["revision"]
        .as_str()
        .expect("photo row includes file revision")
        .to_string();
    assert!(old_rev.starts_with("rev:"), "{old_rev}");
    // Reload from disk and verify the persisted list still yields the revision.
    known(home.path(), PERSON).unwrap().save(true).unwrap();
    forget(home.path());
    home.settled().await;
    let (reloaded, _) = home.photos().await;
    assert_eq!(reloaded[0]["revision"].as_str(), Some(old_rev.as_str()));
    // Replace the file from another session, then try to trash with the old revision.
    let uri = home.uri("Pictures/a.jpg");
    let data = base64::engine::general_purpose::STANDARD.encode(&second);
    home.ask("write", json!({"uri": uri, "data": data})).await;
    let provider = ObjectProvider::new(home.path().to_path_buf(), Weak::new());
    let refused = provider
        .send_raw(&json!({
            "op": "trash",
            "principal_id": PERSON,
            "uri": uri,
            "if_revision": old_rev,
        }))
        .await
        .unwrap();
    assert_eq!(refused["status"], "error", "{refused}");
    assert_eq!(refused["code"], "stale_revision", "{refused}");
    // The newer photo stays intact.
    let (_, after) = large(home.path(), PERSON, &uri).await.unwrap();
    assert_eq!(after, second);
}

#[test]
fn a_pack_that_was_cut_off_is_no_pack() {
    let picture: Jpeg = vec![1u8, 2, 3].into();
    let pictures = vec![("a".repeat(32), picture.clone()), ("b".repeat(32), picture)];
    let bytes = write_pack(&pictures);
    assert_eq!(read_pack(&bytes), Some(pictures));
    assert_eq!(read_pack(&[]), Some(Vec::new()));
    for end in [1, 35, 40, bytes.len() - 1] {
        assert_eq!(read_pack(&bytes[..end]), None, "{end}");
    }
}
