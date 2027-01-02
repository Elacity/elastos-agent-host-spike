#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs;

use super::*;
use crate::app_catalog_sync::{
    ask_for_withdrawals, soon_again, watch_withdrawals, RefreshError, Rounds, Waits, WITHDRAWALS,
};
use crate::app_install::{install_or_update_staged_app, list_installed_apps, remember_publisher};
use crate::bundle_start_tests::{wait_capsule_running, CATALOG_LOOPBACK, PERSON};
use crate::cc4_update_revoke_tests::{homes, publish, runtime, write_component};
use crate::publisher_key::{open_publisher_key, sign_bundle};
use crate::resource_bridge::BridgePrincipal;
use crate::stage_cmd::stage_bundle;

const APP: &str = "notes-app";

fn turn(data: &Path, on: bool) {
    crate::config_file::update(data, |table| {
        table.insert(ENABLED_CONFIG_KEY.into(), on.into());
        Ok(())
    })
    .unwrap();
}

fn no_apps_of_its_own(data: &Path) {
    let none = r#"{"external":{},"capsules":{},"profiles":{}}"#;
    fs::write(data.join("components.json"), none).unwrap();
}

/// Every file below `folder` with its bytes.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                let name = path.strip_prefix(root).unwrap().to_path_buf();
                found.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(folder, folder, &mut found);
    found
}

fn copy_tree(from: &Path, to: &Path) {
    for (name, bytes) in files(from) {
        let path = to.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

fn shelf_3_0() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../goods/3.0")
}

/// A Home with an app that needs another one, and a copy of it in `into`.
/// It gives the copy, and the CID and the maker of the app.
async fn kept_app(maker: &Path, data: &Path, into: &Path) -> Result<(Kept, String, String)> {
    let (rt, key, _, _) = homes(maker, data).await?;
    no_apps_of_its_own(data);
    let mut pin = None;
    for name in ["helper", APP] {
        let folder = maker.join(name);
        let pinned = pin.as_ref().map(|cid: &String| ("helper", cid.as_str()));
        write_component(&folder, name, "0.1.0", false, pinned)?;
        let signed = sign_bundle(maker, &folder, None)?;
        let staged = stage_bundle(&rt, data, &folder, &signed.signature_file).await?;
        pin = Some(staged.cid);
    }
    let cid = pin.unwrap();
    install_or_update_staged_app(&rt, data, &cid).await?;

    let off = keep(data, APP, None, into).unwrap_err().to_string();
    assert_eq!(off, HOW_TO_TURN_ON);
    assert_eq!(fs::read_dir(into)?.count(), 0, "the switch is off");
    turn(data, true);
    let kept = keep(data, APP, None, into)?;
    Ok((kept, cid, key.did().to_string()))
}

#[tokio::test]
async fn a_kept_app_opens_in_another_home_when_nobody_answers() -> Result<()> {
    let (maker, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let shelf = tempfile::tempdir()?;
    let (kept, cid, did) = kept_app(maker.path(), home.path(), shelf.path()).await?;
    assert_eq!((kept.cid.as_str(), kept.needs), (cid.as_str(), 1));
    assert_eq!(kept.folder, shelf.path().join("notes-app-0.1.0"));

    // What lies there is what the maker signed, and a text for a person.
    let mut there = files(&kept.folder);
    let text = there.remove(Path::new(READ_ME)).unwrap();
    let text = String::from_utf8(text)?;
    let key = crate::publisher_key::fingerprint(&crate::crypto::decode_did_key(&did)?);
    let shown = format!("Home shows it as {key}, ");
    assert!(text.contains(&cid) && text.contains(&shown), "{text}");
    assert!(!text.contains("did:"), "{text}");
    // The copy itself holds the whole key where the text says it is.
    let signed = std::str::from_utf8(&there[Path::new(SIGNATURE)])?;
    assert!(signed.contains(&did) && did.contains(":z6Mk"), "{signed}");
    // An ElastOS 3.0.0 without this command cannot open a copy this way.
    let needs = "you need the ElastOS that made this copy, or a later one that still\nhas the command \"elastos lasting\"";
    assert!(text.contains(needs), "{text}");
    let made = files(&maker.path().join(APP));
    let own: BTreeMap<_, _> = there
        .iter()
        .filter_map(|(name, bytes)| Some((name.strip_prefix(BUNDLE).ok()?.into(), bytes.clone())))
        .collect();
    assert_eq!(own, made);
    let needed = there.keys().filter(|name| name.starts_with(NEEDS)).count();
    assert_eq!(needed, files(&maker.path().join("helper")).len() + 1);

    // A copy is never written over another one, and a failure leaves nothing.
    let again = keep(home.path(), APP, None, shelf.path()).unwrap_err();
    assert!(again.to_string().contains("exists already"), "{again}");
    assert_eq!(fs::read_dir(shelf.path())?.count(), 1);
    let missing = keep(home.path(), "other", None, shelf.path()).unwrap_err();
    assert_eq!(missing.to_string(), "This app is not installed.");

    // The maker is gone, and so is the Home that kept the app.
    maker.close()?;
    home.close()?;

    let app = check(&kept.folder)?;
    assert_eq!((app.name.as_str(), app.version.as_str()), (APP, "0.1.0"));
    assert_eq!((&app.cid, &app.maker_did), (&cid, &did));
    assert_eq!(app.needs.len(), 1);
    assert!(app.leans_on.is_empty(), "{:?}", app.leans_on);

    // A copy brings no right with it: the owner of the new Home approves the
    // maker's key first.
    let new = tempfile::tempdir()?;
    let data = new.path();
    no_apps_of_its_own(data);
    let rt = runtime(data).await?;
    let refused = stage_bundle(&rt, data, &app.files, &app.signature).await;
    assert_eq!(refused.unwrap_err().code(), "bundle_trust_set_empty");
    let approved = format!(
        "[[trusted_publishers]]\ndid={did:?}\nfingerprint={:?}\napproved_at=1\n",
        app.maker_key
    );
    fs::write(data.join("config.toml"), approved)?;
    let rt = runtime(data).await?;
    // Home takes the app only after what it needs.
    let alone = stage_bundle(&rt, data, &app.files, &app.signature).await;
    assert_eq!(alone.unwrap_err().code(), "bundle_missing");
    for (files, signature) in &app.needs {
        stage_bundle(&rt, data, files, signature).await?;
    }
    stage_bundle(&rt, data, &app.files, &app.signature).await?;
    install_or_update_staged_app(&rt, data, &cid).await?;
    assert_eq!(list_installed_apps(data)?[0].active_cid, cid);
    let who = Some(BridgePrincipal::for_test(PERSON));
    let (running, _) = rt.start_resident_by_bundle(data, &cid, who).await?;
    wait_capsule_running(&rt, running.id.as_str()).await;
    rt.stop_capsule_by_id(running.id.as_str()).await?;

    // The copy of a copy is the same.
    turn(data, true);
    let second = tempfile::tempdir()?;
    let copied = keep(data, APP, Some(&did), second.path())?;
    assert_eq!(files(&copied.folder), files(&kept.folder));
    Ok(())
}

#[tokio::test]
async fn a_damaged_copy_is_refused_in_clear_words() -> Result<()> {
    let (maker, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let shelf = tempfile::tempdir()?;
    let (kept, _, _) = kept_app(maker.path(), home.path(), shelf.path()).await?;
    let said = |change: &dyn Fn(&Path)| {
        let copy = tempfile::tempdir().unwrap();
        copy_tree(&kept.folder, copy.path());
        check(copy.path()).expect("a whole copy");
        change(copy.path());
        check(copy.path()).unwrap_err().to_string()
    };
    let flip = |file: PathBuf| {
        let mut bytes = fs::read(&file).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(file, bytes).unwrap();
    };
    let needed = |copy: &Path| {
        let needs = fs::read_dir(copy.join(NEEDS)).unwrap().next();
        needs.unwrap().unwrap().path()
    };
    let program = "app.component.wasm";

    let changed = said(&|copy| flip(copy.join(BUNDLE).join(program)));
    assert_eq!(
        changed,
        "The files of this app are not the ones its maker signed. Do not open it."
    );
    let forged = said(&|copy| {
        let file = copy.join(SIGNATURE);
        let mut signed: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        signed["signature"] = "0".repeat(128).into();
        fs::write(file, signed.to_string()).unwrap();
    });
    assert_eq!(
        forged,
        "The maker's signature on this app does not hold. Do not open it."
    );
    let part = said(&|copy| flip(needed(copy).join(BUNDLE).join(program)));
    let lost = said(&|copy| fs::remove_dir_all(needed(copy)).unwrap());
    for part in [part, lost] {
        assert_eq!(
            part,
            "This app needs \"helper\", which is missing or damaged"
        );
    }
    // The other app is whole and signed, but it is not the one that is needed.
    let swapped = said(&|copy| {
        let needed = needed(copy);
        fs::remove_dir_all(&needed).unwrap();
        copy_tree(&copy.join(BUNDLE), &needed.join(BUNDLE));
        fs::copy(copy.join(SIGNATURE), needed.join(SIGNATURE)).unwrap();
    });
    assert!(
        swapped.contains("another one lies in its place"),
        "{swapped}"
    );
    let empty = said(&|copy| fs::remove_dir_all(copy.join(BUNDLE)).unwrap());
    assert!(empty.starts_with("There is no kept app in"), "{empty}");
    Ok(())
}

/// The apps that were frozen with 3.0 lie on the shelf as a kept app does. This
/// version has to take each of them, and says who else has to be there.
#[test]
fn this_home_takes_every_app_of_the_shelf() {
    let postcard = "It uses messages to other people, who need a Home that answers.";
    let expected: [(&str, &[&str]); 5] = [
        ("every-door", &[]),
        ("perpetual-calendar", &[]),
        ("postcard", &[postcard]),
        ("shared-file", &[]),
        ("word-counter", &[]),
    ];
    for (name, others) in expected {
        let app = check(&shelf_3_0().join(name)).unwrap_or_else(|why| panic!("{name}: {why:#}"));
        assert_eq!((app.name.as_str(), app.version.as_str()), (name, "1.0.0"));
        assert_eq!(app.leans_on, others, "{name}");
    }
    // Home's own app comes with Home, and nobody else can bring one like it.
    let own = check(&shelf_3_0().join("documents"))
        .unwrap_err()
        .to_string();
    assert!(own.contains("It is one of Home's own"), "{own}");
    let apps = fs::read_dir(shelf_3_0()).unwrap();
    let apps = apps.filter(|entry| entry.as_ref().unwrap().path().join(BUNDLE).is_dir());
    assert_eq!(apps.count(), expected.len() + 1, "an app is missing here");
}

#[test]
fn a_day_is_said_as_the_calendar_says_it() {
    const NAMES: [&str; 4] = ["January", "February", "March", "December"];
    // Every day from 1970 to 2400, counted one by one.
    let (mut day, mut month, mut year) = (1, 0, 1970_u64);
    let mut said = 0;
    for days in 0.. {
        if year == 2400 {
            break;
        }
        let words = day_in_words(days * DAY + days % DAY);
        let (first, rest) = words.split_once(' ').unwrap();
        let (name, last) = rest.split_once(' ').unwrap();
        assert_eq!(first, day.to_string(), "day {days}: {words}");
        assert_eq!(last, year.to_string(), "day {days}: {words}");
        let known = match month {
            0..=2 => Some(NAMES[month]),
            11 => Some(NAMES[3]),
            _ => None,
        };
        assert!(
            known.is_none_or(|known| known == name),
            "day {days}: {words}"
        );
        said += u32::from(known.is_some());
        let leap = year % 4 == 0 && year % 100 != 0 || year % 400 == 0;
        let long = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        day += 1;
        if day > long[month] {
            (day, month) = (1, month + 1);
        }
        if month == 12 {
            (month, year) = (0, year + 1);
        }
    }
    assert_eq!(said, 430 * (31 + 28 + 31 + 31) + 104);
    assert_eq!(day_in_words(1_798_156_800), "25 December 2026");
}

const START: u64 = 20_000 * DAY;

/// What Home says after one question on each of these days, counted from
/// [`START`]. `true` is a day on which the maker answered.
fn said_after(home: &Path, rounds: &[(u64, bool)]) -> Option<String> {
    let did = "did:key:maker".to_string();
    let _ = fs::remove_file(home.join(MAKERS_FILE));
    for (day, answered) in rounds {
        note_answers(home, &[(did.clone(), Some(*answered))], START + day * DAY).unwrap();
    }
    let last = START + rounds.last().unwrap().0 * DAY;
    words(read_makers(home).unwrap().get(&did), true, last)
}

#[test]
fn only_a_maker_who_was_asked_for_long_is_called_silent() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    turn(home, true);
    let vain = |days: std::ops::Range<u64>| days.map(|day| (day, false)).collect::<Vec<_>>();

    assert_eq!(said_after(home, &[(0, true)]), None);
    assert_eq!(said_after(home, &vain(0..29)), None);
    let month = said_after(home, &vain(0..30)).unwrap();
    let first = day_in_words(START);
    assert!(
        month.starts_with(&format!(
            "The maker of this app has not answered your Home since {first}. The app goes on working"
        )),
        "{month}"
    );
    assert!(!month.contains("gone"), "{month}");

    // Many questions on one day are one day.
    let hours: Vec<_> = (0..200).map(|_| (0, false)).collect();
    assert_eq!(said_after(home, &hours), None);

    // This Home was switched off for two years. Its first days afterwards say
    // nothing about the maker, whether it asked in vain before or not.
    for before in [(0, false), (0, true)] {
        let mut rounds = vec![before];
        rounds.extend(vain(730..750));
        assert_eq!(said_after(home, &rounds), None);
    }

    let mut year = vec![(0, true)];
    year.extend(vain(1..367));
    let gone = said_after(home, &year).unwrap();
    let first = day_in_words(START + DAY);
    assert!(
        gone.contains(&format!("since {first}, for more than a year")),
        "{gone}"
    );
    assert!(
        gone.contains("may be gone. The app goes on working"),
        "{gone}"
    );
    // One answer, and all of it is over.
    year.push((367, true));
    assert_eq!(said_after(home, &year), None);

    let folder = words(None, false, START).unwrap();
    assert!(
        folder.contains("does not know where to ask its maker"),
        "{folder}"
    );
    assert_eq!(words(None, true, START), None, "nobody asked yet");
}

#[test]
fn the_dates_are_kept_only_with_the_switch_on_and_only_for_installed_apps() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let note = |answers: &[(&str, Option<bool>)]| {
        let answers: Vec<_> = answers
            .iter()
            .map(|(did, it)| (did.to_string(), *it))
            .collect();
        note_answers(home, &answers, START).unwrap();
    };
    let known = || read_makers(home).unwrap().into_keys().collect::<Vec<_>>();
    note(&[("one", Some(true))]);
    assert!(!home.join(MAKERS_FILE).exists(), "the switch is off");
    assert!(MakerNotes::read(home, START).is_none());
    assert_eq!(list(home).unwrap_err().to_string(), HOW_TO_TURN_ON);

    turn(home, true);
    note(&[]);
    assert!(!home.join(MAKERS_FILE).exists(), "there is nothing to say");
    note(&[("one", Some(true)), ("two", Some(false)), ("three", None)]);
    assert_eq!(known(), ["one", "two"]);
    // Whom Home did not ask this time keeps the dates. Who has no app here any
    // more leaves.
    note(&[("two", None)]);
    assert_eq!(known(), ["two"]);
    assert_eq!(read_makers(home).unwrap()["two"].silent_days, 1);
    // A damaged list costs these dates and nothing else.
    fs::write(home.join(MAKERS_FILE), "{").unwrap();
    assert!(MakerNotes::read(home, START).is_some());
    note(&[("one", Some(true))]);
    assert_eq!(known(), ["one"]);
    note(&[]);
    assert!(known().is_empty());
}

/// Home starts before it can reach the maker, as on a computer that has just
/// started. The withdrawal comes with the maker's first answer and not an hour later.
#[tokio::test]
async fn a_maker_who_gave_no_answer_is_asked_again_soon() -> Result<()> {
    let (maker, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (remote, data) = (maker.path(), home.path());
    let (rt, _, _, _) = homes(remote, data).await?;
    no_apps_of_its_own(data);
    let app = publish(remote, "0.1.0", false)?;
    let did = open_publisher_key(remote)?.did().to_string();
    let signature = remote.join("app.sig.json");
    fs::write(&signature, &app.bundle_signature_json)?;
    stage_bundle(&rt, data, &remote.join("0.1.0"), &signature).await?;
    install_or_update_staged_app(&rt, data, &app.bundle_cid).await?;
    let device = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public());
    remember_publisher(data, &did, crate::carrier::tests::encode_ticket_for(device))?;
    turn(data, true);
    crate::app_catalog::publish_catalog_revocation(remote, &app.bundle_cid, "Withdrawn")?;
    let catalog = elastos_common::localhost::publisher_root_path(remote).join("app-catalog.json");
    let signed = fs::read(&catalog)?;
    fs::remove_file(&catalog)?;

    let until = async |there: &dyn Fn() -> bool| {
        while !there() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let silent = || {
        let makers = read_makers(data).unwrap_or_default();
        makers.get(&did).is_some_and(|it| it.silent_since.is_some())
    };
    let withdrawn = || {
        let known = crate::bundle_revocation::load_revocations(data).unwrap();
        known.contains_key(&(did.clone(), app.bundle_cid.clone()))
    };
    let waits = Waits {
        again: std::time::Duration::from_millis(20),
        ..WITHDRAWALS
    };
    let home = CATALOG_LOOPBACK.scope(
        remote.to_owned(),
        watch_withdrawals(data.to_owned(), None, waits),
    );
    let person = async {
        until(&silent).await;
        assert!(!withdrawn());
        fs::write(&catalog, signed).unwrap();
        until(&withdrawn).await;
    };
    tokio::select! {
        () = home => unreachable!("Home stopped asking"),
        done = tokio::time::timeout(std::time::Duration::from_secs(20), person) => done?,
    }
    Ok(())
}

/// An app from a folder never has an answer. It must not keep the soon question
/// away from the others. And a withdrawal that Home could not carry out is not done.
#[test]
fn home_asks_again_soon_only_where_that_can_help() {
    for error in [
        RefreshError::Download.into(),
        RefreshError::Unavailable.into(),
        RefreshError::Stage.into(),
        anyhow::Error::from(RefreshError::Unavailable).context("the app did not stop"),
    ] {
        assert!(soon_again(&error), "{error:#}");
    }
    assert!(!soon_again(&anyhow::anyhow!(
        "No trusted source for this publisher"
    )));
}

#[test]
fn a_maker_who_stays_silent_is_soon_asked_only_each_hour() {
    let minutes = |answers: &[bool]| -> Vec<u64> {
        let mut next = WITHDRAWALS.again;
        let mut waits = Vec::new();
        for answered in answers {
            let (wait, after_it) = WITHDRAWALS.after(*answered, next);
            waits.push(wait.as_secs() / 60);
            next = after_it;
        }
        waits
    };
    assert_eq!(minutes(&[false; 8]), [1, 2, 4, 8, 16, 32, 60, 60]);
    assert_eq!(
        minutes(&[true, false, false, true, false]),
        [60, 1, 2, 60, 1]
    );
}

/// Somebody who is gone for good keeps nobody else from being asked again soon.
#[test]
fn a_maker_who_is_gone_takes_the_short_wait_from_nobody() {
    let mut rounds = Rounds::new(WITHDRAWALS);
    let mut minutes = |open: Option<&[&str]>| {
        let open = open.map(|open| open.iter().map(ToString::to_string).collect());
        rounds.after(open).as_secs() / 60
    };
    for wait in [1, 2, 4, 8, 16, 32, 60, 60] {
        assert_eq!(minutes(Some(&["gone"])), wait);
    }
    assert_eq!(minutes(Some(&["gone", "asleep"])), 1);
    assert_eq!(minutes(Some(&["gone", "asleep"])), 2);
    // A round that Home itself could not begin says nothing about anybody.
    assert_eq!(minutes(None), 4);
    assert_eq!(minutes(Some(&["gone"])), 8);
    assert_eq!(minutes(Some(&["asleep"])), 1);
    assert_eq!(minutes(Some(&[])), 60);
    assert_eq!(minutes(Some(&["gone"])), 1);
}

/// Two makers, and one of them answers. Home has the withdrawal of the other
/// one with their first answer and not an hour later. Whom nobody can ask, or
/// whom the owner does not trust, is asked with everybody else each hour.
#[tokio::test]
async fn one_answer_of_two_makers_does_not_speak_for_the_other() -> Result<()> {
    let (maker, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (remote, data) = (maker.path(), home.path());
    // The second maker's own folder is another one, and both hand out their list
    // in the one that Home reads.
    let (_, first, _, _) = homes(remote, data).await?;
    no_apps_of_its_own(data);
    let own = tempfile::tempdir()?;
    let second = open_publisher_key(own.path())?;
    let config = data.join("config.toml");
    let first_alone = fs::read_to_string(&config)?;
    let both = format!(
        "{first_alone}[[trusted_publishers]]\ndid={:?}\nfingerprint={:?}\napproved_at=1\n",
        second.did(),
        second.fingerprint()
    );
    fs::write(&config, &both)?;
    let rt = runtime(data).await?;
    let mut apps = Vec::new();
    for (from, name) in [(remote, "notes-app"), (own.path(), "other-app")] {
        let folder = from.join(name);
        write_component(&folder, name, "0.1.0", false, None)?;
        let app = crate::app_catalog::publish_catalog_app(from, &folder)?;
        let app = app.entries.into_iter().next().unwrap();
        let signature = from.join("app.sig.json");
        fs::write(&signature, &app.bundle_signature_json)?;
        stage_bundle(&rt, data, &folder, &signature).await?;
        install_or_update_staged_app(&rt, data, &app.bundle_cid).await?;
        apps.push(app.bundle_cid);
    }
    let ask = || async {
        Box::pin(CATALOG_LOOPBACK.scope(remote.to_owned(), ask_for_withdrawals(data, None))).await
    };
    let (first, second) = (first.did().to_string(), second.did().to_string());
    // Both came from a folder, so nobody is there to ask.
    assert!(ask().await?.is_empty());
    let address = |did: &str, number: u8| {
        let device = iroh::SecretKey::from_bytes(&[number; 32]).public();
        let ticket = crate::carrier::tests::encode_ticket_for(iroh::EndpointAddr::new(device));
        remember_publisher(data, did, ticket)
    };
    address(&first, 7)?;
    assert!(ask().await?.is_empty(), "the other one left no address");
    address(&second, 8)?;
    assert_eq!(ask().await?, BTreeSet::from([second.clone()]));
    fs::write(&config, first_alone)?;
    assert!(ask().await?.is_empty(), "the owner does not trust them");
    fs::write(&config, both)?;

    crate::app_catalog::publish_catalog_revocation(own.path(), &apps[1], "Withdrawn")?;
    let list =
        |from: &Path| elastos_common::localhost::publisher_root_path(from).join("app-catalog.json");
    let withdrawn = || {
        let known = crate::bundle_revocation::load_revocations(data).unwrap();
        known.contains_key(&(second.clone(), apps[1].clone()))
    };
    let cursors = data.join("ElastOS/System/Auth/publisher-catalog-cursors.json");
    fs::remove_file(&cursors)?;
    let until = async |there: &dyn Fn() -> bool| {
        while !there() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let waits = Waits {
        again: std::time::Duration::from_millis(20),
        ..WITHDRAWALS
    };
    let home = CATALOG_LOOPBACK.scope(
        remote.to_owned(),
        watch_withdrawals(data.to_owned(), None, waits),
    );
    let person = async {
        // The first one has answered.
        until(&|| cursors.exists()).await;
        assert!(!withdrawn());
        fs::copy(list(own.path()), list(remote)).unwrap();
        until(&withdrawn).await;
    };
    tokio::select! {
        () = home => unreachable!("Home stopped asking"),
        done = tokio::time::timeout(std::time::Duration::from_secs(20), person) => done?,
    }
    Ok(())
}

/// The maker answers, and Home cannot stop the app yet, as while it still
/// starts. Then it tries again soon, and the maker counts as heard.
#[tokio::test]
async fn a_withdrawal_that_home_could_not_carry_out_is_tried_again_soon() -> Result<()> {
    let (maker, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (remote, data) = (maker.path(), home.path());
    let (rt, _, _, _) = homes(remote, data).await?;
    no_apps_of_its_own(data);
    let app = publish(remote, "0.1.0", false)?;
    let did = open_publisher_key(remote)?.did().to_string();
    let signature = remote.join("app.sig.json");
    fs::write(&signature, &app.bundle_signature_json)?;
    stage_bundle(&rt, data, &remote.join("0.1.0"), &signature).await?;
    install_or_update_staged_app(&rt, data, &app.bundle_cid).await?;
    let device = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public());
    remember_publisher(data, &did, crate::carrier::tests::encode_ticket_for(device))?;
    turn(data, true);
    crate::app_catalog::publish_catalog_revocation(remote, &app.bundle_cid, "Withdrawn")?;
    let ask = || async {
        Box::pin(CATALOG_LOOPBACK.scope(remote.to_owned(), ask_for_withdrawals(data, None))).await
    };
    // The program that runs the apps is named here and does not answer.
    let named = crate::runtime_control::home_runtime_coord_path(data);
    fs::write(&named, b"not-a-runtime")?;
    assert_eq!(ask().await?, BTreeSet::from([did.clone()]));
    let heard = read_makers(data)?.remove(&did).unwrap();
    assert!(heard.heard_at.is_some() && heard.silent_since.is_none());
    fs::remove_file(&named)?;
    assert!(ask().await?.is_empty());
    Ok(())
}

/// The hourly question of a real Home, and the line that Marketplace shows.
#[tokio::test]
async fn home_says_since_when_a_maker_does_not_answer() -> Result<()> {
    let (maker, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (remote, data) = (maker.path(), home.path());
    let (rt, _, _, _) = homes(remote, data).await?;
    no_apps_of_its_own(data);
    let app = publish(remote, "0.1.0", false)?;
    let did = open_publisher_key(remote)?.did().to_string();
    let signature = remote.join("app.sig.json");
    fs::write(&signature, &app.bundle_signature_json)?;
    stage_bundle(&rt, data, &remote.join("0.1.0"), &signature).await?;
    install_or_update_staged_app(&rt, data, &app.bundle_cid).await?;
    let ask = || async {
        Box::pin(CATALOG_LOOPBACK.scope(remote.to_owned(), ask_for_withdrawals(data, None))).await
    };
    let maker_now = || read_makers(data).unwrap().remove(&did);
    let shown = || -> Option<String> {
        let rows = crate::api::gateway::capsule_catalog_snapshot(data);
        let rows = rows["capsules"].as_array().unwrap();
        let row = rows.iter().find(|row| row["name"] == APP).unwrap();
        assert_eq!(row["launchable"], true, "{row}");
        Some(row.get("maker_note")?.as_str()?.to_string())
    };

    // Without an address nobody is asked, and Home says so.
    turn(data, true);
    assert!(ask().await?.is_empty(), "nobody has to be asked again soon");
    assert_eq!(maker_now(), None);
    assert!(shown().unwrap().contains("came to your Home from a folder"));

    // Home keeps only an address that names a device.
    let device = iroh::EndpointAddr::new(iroh::SecretKey::from_bytes(&[7; 32]).public());
    remember_publisher(data, &did, crate::carrier::tests::encode_ticket_for(device))?;
    turn(data, false);
    ask().await?;
    assert_eq!((maker_now(), shown()), (None, None), "the switch is off");

    turn(data, true);
    ask().await?;
    let heard = maker_now().unwrap();
    assert!(
        heard.heard_at.is_some() && heard.silent_days == 0,
        "{heard:?}"
    );
    assert_eq!(shown(), None);
    let line = list(data)?.remove(0);
    assert!(
        line.starts_with("notes-app 0.1.0: Its maker last answered on "),
        "{line}"
    );

    // Something else answers at the maker's address: it is not the maker, and
    // it does not say that the maker is gone.
    let catalog = elastos_common::localhost::publisher_root_path(remote).join("app-catalog.json");
    let signed = fs::read(&catalog)?;
    fs::write(&catalog, "{}")?;
    let soon = BTreeSet::from([did.clone()]);
    assert_eq!(ask().await?, soon, "the maker may be there again soon");
    assert_eq!(maker_now().unwrap(), heard);

    fs::remove_file(&catalog)?;
    assert_eq!(ask().await?, soon, "the maker is asked again soon");
    ask().await?;
    let silent = maker_now().unwrap();
    assert_eq!(silent.heard_at, heard.heard_at);
    assert!(
        silent.silent_since.is_some() && silent.silent_days <= 2,
        "{silent:?}"
    );
    assert_eq!(shown(), None, "one day is no silence");

    // Thirty such days later.
    for day in 1..30 {
        note_answers(data, &[(did.clone(), Some(false))], now() + day * DAY)?;
    }
    let note = shown().unwrap();
    assert!(note.contains("has not answered your Home since"), "{note}");
    assert!(list(data)?[0].ends_with(&note));
    turn(data, false);
    assert_eq!(shown(), None, "the switch is off");

    turn(data, true);
    fs::write(&catalog, signed)?;
    ask().await?;
    assert_eq!(shown(), None, "the maker answered again");
    Ok(())
}

#[test]
fn when_a_maker_answered_is_known_after_an_undo() {
    let home = tempfile::tempdir().unwrap();
    let maker = Maker {
        heard_at: Some(7),
        ..Maker::default()
    };
    let kept = Makers {
        schema: MAKERS_SCHEMA.into(),
        makers: BTreeMap::from([("maker".to_string(), maker.clone())]),
    };
    let later = crate::home_secrets::of_a_later_version(&kept, &["", "/makers/maker"]);
    let path = home.path().join(MAKERS_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, later.to_string()).unwrap();
    assert_eq!(read_makers(home.path()).unwrap()["maker"], maker);
}
