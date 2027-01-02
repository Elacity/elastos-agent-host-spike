//! What the two services make of Home's own people. The calls themselves, with
//! a real Home behind them, are in gateway_tests/room/contact_request.rs.

use super::super::{HomeIdentitySummary, HomePeopleSummary, HomeProfileSummary};
use super::super::{HomePeopleContactSummary as Contact, ProfileReadinessSummary};
use super::*;

fn contact(n: usize, name: &str, relationship: &str) -> Contact {
    Contact {
        contact_id: format!("contact:{n:024x}"),
        remote_profile_did: Some(format!("did:key:z6Mk{n:05}")),
        added_at: 1_700_000_000 + n as u64,
        conversation_id: Some(format!("direct:{n}")),
        display_name: name.into(),
        handle: None,
        relationship: relationship.into(),
        can_message: relationship == "connected",
        device_label: None,
        profile_card: None,
        last_seen_at: None,
        reachable: Some(n.is_multiple_of(2)),
        delivery_detail: None,
    }
}

fn people(all: Vec<Contact>) -> home::PeopleFound {
    let (blocked, contacts) = all.into_iter().partition(|it| it.relationship == "blocked");
    let mut discovery = home::unconfigured_people_discovery_summary();
    discovery.configured = true;
    home::PeopleFound {
        identity: HomeIdentitySummary {
            device_did: None,
            profile_readiness: Some(ProfileReadinessSummary::ready()),
            recovery_readiness: None,
            profile_setup_display_name: None,
            profile: Some(HomeProfileSummary {
                schema: String::new(),
                display_name: "Owner".into(),
                handle: None,
            }),
        },
        profile_id: Some("did:key:z6MkOwner".into()),
        people: HomePeopleSummary {
            contacts,
            blocked,
            ..HomePeopleSummary::default()
        },
        discovery,
        asking: Vec::new(),
        shared_ids: Default::default(),
    }
}

fn list(found: &home::PeopleFound, own: bool, asked: Value) -> Value {
    contacts(found, &read::<Part>("list", asked).unwrap(), own).unwrap()
}

fn names(answer: &Value, of: &str) -> Vec<String> {
    let rows = answer[of].as_array().unwrap().iter();
    rows.map(|row| row["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn the_app_of_home_sees_every_state_and_another_app_sees_contacts_only() {
    let mut anna = contact(2, "Anna", "connected");
    anna.handle = Some("ann".into());
    let mut waits = contact(3, "", "requested");
    waits.delivery_detail = Some("not yet");
    let mut found = people(vec![
        contact(1, "zoe", "connected"),
        contact(4, "Ended", "removed_you"),
        contact(5, "Out", "blocked"),
        contact(6, "", "removed"),
        waits,
        anna,
    ]);
    found.asking.push(home::PeopleAsking {
        request_hash: "sha256:ab".into(),
        name: "New".into(),
        handle: None,
        created_at: 7,
    });

    let own = list(&found, true, json!({}));
    // By name, contacts first. The damaged row without a name is not shown.
    assert_eq!(names(&own, "contacts"), ["Anna", "zoe", "", "Ended"]);
    assert_eq!((&own["total"], &own["found"]), (&json!(4), &json!(4)));
    assert_eq!((&own["blocked"], &own["requests"]), (&json!(1), &json!(1)));
    assert_eq!(own["connected"], 2, "who was asked once is no contact");
    assert_eq!(own["asking"][0]["id"], "sha256:ab");
    assert_eq!(own["asking"][0]["at"], 7000);
    assert_eq!(
        own["contacts"][0],
        json!({ "id": format!("contact:{:024x}", 2), "public_id": "did:key:z6Mk00002", "name": "Anna",
            "handle": "ann", "status": "connected", "online": true, "can_message": true,
            "conversation": "direct:2", "at": 1_700_000_002_000_u64 })
    );
    assert_eq!(own["contacts"][2]["note"], "not yet");
    assert!(own["contacts"][2].get("online").is_none(), "{own}");
    assert_eq!(own["contacts"][3]["status"], "removed_you");
    assert!(own["contacts"][3].get("conversation").is_none(), "{own}");
    let blocked = list(&found, true, json!({ "show": "blocked" }));
    assert_eq!(names(&blocked, "contacts"), ["Out"]);
    let only = list(&found, true, json!({ "show": "contacts" }));
    assert_eq!(names(&only, "contacts"), ["Anna", "zoe"]);

    for asked in [json!({}), json!({ "show": "blocked" })] {
        let other = list(&found, false, asked);
        assert_eq!(names(&other, "contacts"), ["Anna", "zoe"]);
        assert_eq!(
            other["contacts"][1],
            json!({ "id": format!("contact:{:024x}", 1), "public_id": "did:key:z6Mk00001",
                "name": "zoe", "status": "connected", "online": false, "can_message": true,
                "conversation": "direct:1" })
        );
        assert_eq!(other["requests"], 1);
        for hidden in ["asking", "blocked", "connected"] {
            assert!(other.get(hidden).is_none(), "{hidden}");
        }
    }
}

#[test]
fn a_name_or_a_handle_finds_somebody() {
    let mut anna = contact(1, "Änna Berg", "connected");
    anna.handle = Some("ann".into());
    let found = people(vec![anna, contact(2, "Bert", "connected")]);
    for find in ["änn", " BERG ", "@ann", "ann"] {
        let answer = list(&found, true, json!({ "find": find }));
        assert_eq!(names(&answer, "contacts"), ["Änna Berg"], "{find}");
        assert_eq!((&answer["total"], &answer["found"]), (&json!(2), &json!(1)));
    }
    let nobody = list(&found, true, json!({ "find": "zz" }));
    assert_eq!(
        (names(&nobody, "contacts").len(), &nobody["found"]),
        (0, &json!(0))
    );
    let long = Part {
        find: "x".repeat(FIND_MAX + 1),
        ..Part::default()
    };
    assert_eq!(contacts(&found, &long, true).unwrap_err().why, Why::Invalid);
}

/// Thousands of contacts come in parts that together are all of them, once
/// each and in one order, and every part is far under what an answer may have.
#[test]
fn thousands_of_people_come_in_parts() {
    const MANY: usize = 5_000;
    let name = |n: usize| format!("{} {}", "Person".repeat(12), (n * 7919) % MANY);
    let mut found = people(
        (0..MANY)
            .map(|n| contact(n, &name(n), "connected"))
            .collect(),
    );
    found.discovery.discovered_peers = (0..MANY)
        .map(|n| home::HomePeopleDiscoveryPeerSummary {
            advertisement_id: format!("sha256:{n:064x}"),
            display_name: name(n),
            handle: None,
            last_seen_at: 1,
            status: if n % 2 == 0 { "visible" } else { "contact" },
        })
        .collect();
    let at = list(&found, true, json!({}))["at"].clone();
    let mut ids = std::collections::BTreeSet::new();
    let mut last = String::new();
    for from in (0..MANY).step_by(200) {
        let answer = list(&found, true, json!({ "from": from, "max": 200 }));
        assert!(answer.to_string().len() < 200 * 1024);
        assert_eq!((&answer["at"], &answer["total"]), (&at, &json!(MANY)));
        for row in answer["contacts"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap().to_lowercase();
            assert!(last <= name, "{last} {name}");
            last = name;
            assert!(ids.insert(row["id"].as_str().unwrap().to_string()));
        }
    }
    assert_eq!(ids.len(), MANY);
    let end = list(&found, true, json!({ "from": MANY }));
    assert!(end["contacts"].as_array().unwrap().is_empty());
    assert_eq!(end["nearby"].as_array().unwrap().len(), PART);
    let near = |from: usize| {
        let asked = read::<Part>("nearby", json!({ "from": from })).unwrap();
        nearby(&found, &asked).unwrap()
    };
    assert_eq!(near(0)["found"], MANY);
    assert_eq!(near(0)["nearby"][0]["status"], "visible");
    assert_eq!(near(MANY - 200)["nearby"][199]["status"], "contact");
    for max in [201, usize::MAX] {
        let asked = read::<Part>("list", json!({ "max": max })).unwrap();
        let refused = contacts(&found, &asked, true).unwrap_err();
        assert_eq!(refused.said, "Home gives at most 200 people at once.");
    }
    // One change anywhere gives the whole list another name.
    found.people.contacts[4_321].reachable = Some(true);
    assert_ne!(list(&found, true, json!({}))["at"], at);
}

#[test]
fn a_profile_says_what_can_be_done_with_it() {
    let mut found = people(Vec::new());
    assert_eq!(profile(&found)["state"], "ready");
    assert_eq!(profile(&found)["name"], "Owner");
    assert_eq!(profile(&found)["public"]["can"], true);
    assert_eq!(profile(&found)["public"]["reachable"], true);
    found.discovery.configured = false;
    assert_eq!(profile(&found)["public"]["reachable"], false);
    found.discovery.configured = true;
    found.discovery.status = "community_left".into();
    assert_eq!(profile(&found)["public"]["can"], false);
    found.identity.profile_readiness = Some(ProfileReadinessSummary::setup_required());
    found.identity.profile = None;
    found.identity.profile_setup_display_name = Some("Maya".into());
    found.profile_id = None;
    let fresh = profile(&found);
    assert_eq!(
        (&fresh["state"], &fresh["suggested"]),
        (&json!("new"), &json!("Maya"))
    );
    assert!(fresh.get("id").is_none());
    for readiness in [None, Some(ProfileReadinessSummary::ready())] {
        found.identity.profile_readiness = readiness;
        assert_eq!(profile(&found)["state"], "unavailable");
    }
}

#[test]
fn a_field_too_many_refuses_the_call() {
    assert!(read::<Part>("list", json!({ "person": "person:b" })).is_err());
    assert!(read::<Part>("list", json!({ "from": -1 })).is_err());
    assert!(read::<Id>("add", json!({ "id": "a", "session": "s" })).is_err());
    assert!(read::<On>("public", json!({ "on": "yes" })).is_err());
    assert!(read::<Nothing>("refresh", json!({ "a": 1 })).is_err());
    assert!(read::<Nothing>("refresh", json!([])).is_err());
}

#[tokio::test]
async fn only_words_for_the_person_reach_the_app() {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let told = |status: StatusCode, words: &'static str| async move {
        let refused = settled((status, words).into_response(), NOT_DONE).await;
        let refused = refused.unwrap_err();
        (refused.why, refused.said)
    };
    let kept = NOT_DONE.to_string();
    assert_eq!(
        told(StatusCode::BAD_REQUEST, "That isn't a DID.").await,
        (Why::Invalid, "That isn't an ID.".into())
    );
    assert_eq!(
        told(StatusCode::CONFLICT, "Wait for answers.").await,
        (Why::Conflict, "Wait for answers.".into())
    );
    assert_eq!(
        told(StatusCode::CONFLICT, "the provider said no").await,
        (Why::Conflict, kept.clone())
    );
    for status in [
        StatusCode::NOT_FOUND,
        StatusCode::FORBIDDEN,
        StatusCode::INTERNAL_SERVER_ERROR,
    ] {
        let words = "/Users/somebody/data is missing";
        assert_eq!(told(status, words).await, (Why::Unavailable, kept.clone()));
    }
}

#[test]
fn names_with_accents_stand_beside_their_letters_and_are_found_without_them() {
    let mut found = people(vec![
        contact(1, "Zoe", "connected"),
        contact(2, "Émile", "connected"),
        contact(3, "Emil", "connected"),
        contact(4, "Straße", "connected"),
        contact(5, "Strassen", "connected"),
    ]);
    let answer = list(&found, true, json!({}));
    let order = ["Emil", "Émile", "Straße", "Strassen", "Zoe"];
    assert_eq!(names(&answer, "contacts"), order);
    for find in ["emile", "E\u{301}MILE"] {
        let answer = list(&found, true, json!({ "find": find }));
        assert_eq!(names(&answer, "contacts"), ["Émile"], "{find}");
    }
    found.discovery.discovered_peers = ["Zoe", "Ömer", "Omar"]
        .iter()
        .enumerate()
        .map(|(n, name)| home::HomePeopleDiscoveryPeerSummary {
            advertisement_id: format!("sha256:{n:064x}"),
            display_name: (*name).into(),
            handle: None,
            last_seen_at: 1,
            status: "visible",
        })
        .collect();
    let near: Vec<String> = visible(&found, "")
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(near, ["Omar", "Ömer", "Zoe"]);
}
