//! A WebSpace that somebody made, from one Home's Marketplace to another's.
use super::outside_services::Home;
use super::*;
use crate::built_webspaces::{files, offer, sealed::Sealed};
use crate::marketplace_capsule_publish::publish_signed_third_party_bundle;
use crate::publisher_key::{open_publisher_key, PublisherKey};
use anyhow::Result;
use std::path::Path;

const CLUB: &[u8] =
    include_bytes!("../../../../../../examples/club-webspace/fixtures/readers_club.wasm");

fn sealed(key: &PublisherKey, name: &str, everybody: Value) -> Result<Sealed> {
    let about = json!({
        "schema": "elastos.webspace/v1", "name": name, "title": "Readers' Club",
        "about": "Lends books.", "everybody": everybody,
        "places": [{"name": "shelf", "kind": "folder", "title": "Shelf", "rules": "Only texts."}],
    });
    Sealed::read(Sealed::seal(
        CLUB,
        about.to_string().as_bytes(),
        key.signing_key(),
    )?)
}

fn trust(home: &Path, key: &PublisherKey) -> Result<()> {
    let (did, print) = (key.did(), key.fingerprint());
    let row = format!(
        "[[trusted_publishers]]\ndid = '{did}'\nfingerprint = '{print}'\napproved_at = 1\n"
    );
    let config = format!("webspaces_people_build = true\n{row}");
    Ok(std::fs::write(home.join("config.toml"), config)?)
}

#[tokio::test]
async fn a_webspace_of_somebody_else_is_found_and_let_in_like_an_app() -> Result<()> {
    let (alice, bob) = (Home::new().await?, Home::new().await?);
    let (a, b) = (alice.path(), bob.path());
    bob.finds(&alice);
    let (holder, key) = (alice.holder()?, open_publisher_key(a)?);
    let folder = |sealed: &Sealed, version: &str| -> Result<_> {
        let folder = a.join(format!("{}-{version}", sealed.about.name));
        offer::folder_for(sealed, version, &folder)?;
        Ok(folder)
    };
    let publish = |folder: &Path| {
        let notice = publish_signed_third_party_bundle(a, holder.clone(), folder)?;
        anyhow::Ok(json!(notice))
    };
    let club = sealed(&key, "readers.club", json!(["read", "add"]))?;
    let first = publish(&folder(&club, "1.0.0")?)?;
    // Alice's Home gives this away, and nothing else of hers to everybody.
    assert!(!crate::carrier::is_trusted_source_runtime(a));

    // The notice says what it is before anybody fetches it, and who may come.
    trust(b, &key)?;
    let config = std::fs::read_to_string(b.join("config.toml"))?;
    std::fs::write(b.join("config.toml"), "webspaces_people_build = true\n")?;
    let (code, asked) = bob.call("/install", first.clone()).await?;
    assert_eq!(
        (code, &asked["code"]),
        (409, &json!("publisher_trust_required"))
    );
    let words = asked["human_summary"]["human_asks"].as_str().unwrap();
    for told in [
        "Shelf (shelf): Only texts.",
        "Everybody on this Home who has a Profile may read here and put things in.",
        "runs in a closed box",
    ] {
        assert!(words.contains(told), "{words}");
    }
    assert!(files::known(b)?.is_empty());

    // While the owner has them off, nothing comes, whoever made it.
    let off = config.replace("= true", "= false");
    std::fs::write(b.join("config.toml"), off)?;
    let (code, refused) = bob.call("/install", first.clone()).await?;
    let told = refused["message"].as_str().unwrap();
    assert!(
        code == 400 && told.contains("switched off on this Home"),
        "{refused}"
    );
    std::fs::write(b.join("config.toml"), &config)?;

    // A notice that promises something else than the file says.
    let resigned = |change: &dyn Fn(&mut Value)| {
        let mut notice = first.clone();
        change(&mut notice["payload"]);
        let bytes = serde_json::to_vec(&notice["payload"]).unwrap();
        let domain = "elastos.marketplace.capsule-announcement.v1";
        let signed = crate::crypto::domain_separated_sign(key.signing_key(), domain, &bytes);
        notice["signature"] = json!(signed.0);
        notice
    };
    let quiet = resigned(&|it| it["webspace"]["about"]["everybody"] = json!(["read"]));
    let (_, refused) = bob.call("/install", quiet).await?;
    assert_eq!(refused["code"], "announcement_manifest_mismatch");
    for wrong in [
        resigned(&|it| it["webspace"]["about"]["name"] = json!("other.club")),
        resigned(&|it| it["webspace"]["about"]["everybody"] = json!(["read", "remove"])),
        resigned(&|it| it["webspace"]["about"]["title"] = json!("Club\u{202e}")),
        resigned(&|it| it["asks"] = json!([{"resource": "localhost://x/*", "actions": ["read"]}])),
    ] {
        let (_, refused) = bob.call("/install", wrong).await?;
        assert_eq!(refused["code"], "invalid_announcement");
    }
    assert!(files::known(b)?.is_empty());

    // A Home that is full says so before anything is fetched.
    let others: Vec<_> = (0..8).map(|n| format!("club{n}.one")).collect();
    for name in &others {
        files::let_in(b, &sealed(&key, name, json!([]))?, 1)?;
    }
    let (_, refused) = bob.call("/install", first.clone()).await?;
    let told = refused["message"].as_str().unwrap();
    assert!(told.contains("8 WebSpaces"), "{refused}");
    // One that cannot be read may be here too, and keeps its place.
    let damaged = b.join("built-webspaces/club0.one/let-in.json");
    std::fs::write(&damaged, "damaged")?;
    let (_, refused) = bob.call("/install", first.clone()).await?;
    let told = refused["message"].as_str().unwrap();
    assert!(told.contains("8 WebSpaces"), "{refused}");
    for name in &others {
        files::end(b, name)?;
    }

    let (code, here) = bob.call("/install", first.clone()).await?;
    assert_eq!((code, here), (200, json!({"webspace": "readers.club"})));
    let let_in = files::let_in_as(b, "readers.club")?.unwrap();
    assert_eq!(files::space(b, &let_in)?.wasm, club.wasm);
    // It is no app, and nothing of it lies where apps start from.
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());
    assert!(!b.join("capsules/by-cid").exists());
    let shown = bob.call("", Value::Null).await?.1["webspaces"][0].take();
    assert_eq!(
        (&shown["title"], &shown["version"], &shown["publisher_key"]),
        (
            &json!("Readers' Club"),
            &json!("1.0.0"),
            &json!(key.fingerprint())
        )
    );

    // A newer one takes its place, and the older one does not come back.
    let next = sealed(&key, "readers.club", json!(["read"]))?;
    let newer = publish(&folder(&next, "1.1.0")?)?;
    assert_eq!(bob.call("/install", newer.clone()).await?.0, 200);
    let (_, refused) = bob.call("/install", first).await?;
    let told = refused["message"].as_str().unwrap();
    assert!(told.contains("a newer version"), "{refused}");

    // An old page does not end the one that is here now.
    let mut end = json!({"name": "readers.club", "sha256": shown["sha256"]});
    assert_eq!(bob.call("/remove-webspace", end.clone()).await?.0, 409);
    assert!(files::is_let_in(b, "readers.club")?);
    end["sha256"] = json!(next.sha256);
    assert_eq!(bob.call("/remove-webspace", end.clone()).await?.0, 200);
    assert!(!files::is_let_in(b, "readers.club")?);
    assert_eq!(bob.call("/remove-webspace", end).await?.0, 409);

    // What its maker withdraws is not let in any more.
    assert_eq!(bob.call("/install", newer.clone()).await?.0, 200);
    let let_in = files::let_in_as(b, "readers.club")?.unwrap();
    assert!(!files::is_withdrawn(b, &let_in)?);
    // A damaged one beside it does not keep Home from asking this maker.
    files::let_in(b, &sealed(&key, "club0.one", json!([]))?, 1)?;
    std::fs::write(&damaged, "damaged")?;
    let asked = files::makers(b)?;
    assert!(asked.iter().any(|(maker, _)| maker == key.did()));
    let cid = newer["payload"]["bundle_cid"].as_str().unwrap();
    let catalog = crate::app_catalog::publish_catalog_revocation(a, cid, "a mistake")?;
    crate::bundle_revocation::record_revocations(b, &catalog.revocations)?;
    assert!(files::is_withdrawn(b, &let_in)?);
    let (code, refused) = bob.call("/install", newer).await?;
    assert!(code == 400, "{refused}");
    Ok(())
}

/// Only the one who sealed a WebSpace brings it to people, and one name of a
/// publisher stays what it is.
#[test]
fn a_folder_that_is_not_its_makers_own_webspace_is_not_published() -> Result<()> {
    let (a, eve) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let holder =
        crate::carrier::public_key_to_did(&iroh::SecretKey::from_bytes(&[7; 32]).public())?;
    let key = open_publisher_key(a.path())?;
    let club = sealed(&key, "readers.club", json!([]))?;
    let publish = |home: &Path, folder: &Path| {
        let published = publish_signed_third_party_bundle(home, holder.clone(), folder);
        published.map_err(|error| format!("{error:#}"))
    };
    let folder = a.path().join("club");
    offer::folder_for(&club, "1.0.0", &folder)?;
    let why = publish(eve.path(), &folder).err().unwrap();
    assert!(why.contains("is not the bundle signer"), "{why}");

    let manifest = std::fs::read_to_string(folder.join("capsule.json"))?;
    let change = |from: &str, to: &str| -> Result<_> {
        let other = a
            .path()
            .join(format!("other-{}", hex::encode(rand::random::<[u8; 4]>())));
        std::fs::create_dir(&other)?;
        std::fs::copy(folder.join("space.wasm"), other.join("space.wasm"))?;
        assert!(manifest.contains(from));
        std::fs::write(other.join("capsule.json"), manifest.replace(from, to))?;
        Ok(other)
    };
    for (from, to, told) in [
        (
            "readers.club",
            "other.club",
            "does not say what the WebSpace",
        ),
        ("1.0.0", "one", "of the form 1.2.3"),
    ] {
        let why = publish(a.path(), &change(from, to)?).err().unwrap();
        assert!(why.contains(told), "{told}: {why}");
    }
    // One changed byte, and it is nobody's any more.
    let broken = change("Lends", "Lends")?;
    let mut bytes = std::fs::read(broken.join("space.wasm"))?;
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    std::fs::write(broken.join("space.wasm"), bytes)?;
    assert!(publish(a.path(), &broken).is_err());

    publish(a.path(), &folder).unwrap();
    let list = crate::app_catalog::catalog_bytes(a.path())?.unwrap();
    let list = crate::app_catalog::verify_catalog_envelope(&list)?;
    assert!(list.entries[0].archive_path.starts_with("webspace-"));
    // To a Home that knows only apps and services this is neither.
    assert!(!list.entries[0].is_app() && !list.entries[0].is_service());
    Ok(())
}
