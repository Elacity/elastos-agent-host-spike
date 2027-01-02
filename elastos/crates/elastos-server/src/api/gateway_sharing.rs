//! What the Sharing app may ask of Home, and what Home answers.
//!
//! The app shows one person what they share with their contacts and what they
//! asked their contacts for. It runs in a process of its own and knows nobody.
//! Its two calls come in through [`home_door`](crate::api::home_door), which
//! knows the person from the launch. The rules for sharing are in
//! `gateway_home_system.rs`; here they only get the words and the size of a
//! screen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use elastos_runtime::provider::ProviderRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::gateway_home_system::{change_sharing, sharing_summary, ServicesOfferUpdateRequest};
use super::{HomeLaunchTokenContext, HomeServiceOfferSummary, HomeServicesSummary};
use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;

/// People on one screen of the Sharing app: it has eight controls, and four of
/// them lead on. System asks for more at once and says how many.
const PEOPLE_ON_A_PAGE: usize = 4;
/// System lists many people at once. An answer has to fit one frame.
const MOST_PEOPLE_ON_A_PAGE: usize = 100;
/// The app shows these names on one line, and nobody can change them there.
const MOST_SET_UP_HERE: usize = 32;

/// The two calls. Nothing else about a person can be asked here.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SharingCall {
    List(SharingPage),
    Change(ServicesOfferUpdateRequest),
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharingPage {
    #[serde(default)]
    page: usize,
    /// One offer of the contact that has to be on the page, wherever they are
    /// in the list by now.
    #[serde(default)]
    person: Option<String>,
    /// How many contacts one page has.
    #[serde(default)]
    max: Option<usize>,
}

impl SharingCall {
    /// The call an app wrote, or `None` when it is not one of the two.
    pub(crate) fn read(operation: &str, request: &Value) -> Option<Self> {
        match operation {
            "list" => SharingPage::deserialize(request).ok().map(Self::List),
            "change" => ServicesOfferUpdateRequest::deserialize(request)
                .ok()
                .map(Self::Change),
            _ => None,
        }
    }
}

/// One thing of this Home that its person can share.
#[derive(Debug, Serialize)]
struct Mine {
    offer_id: String,
    kind: String,
    /// A hosted model has a name. What this computer has, has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    shared: bool,
    /// The terms to accept before a hosted model is shared, and how the yes to
    /// exactly these terms is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    terms: Option<Terms>,
}

#[derive(Debug, Serialize)]
struct Terms {
    ack: String,
    text: String,
}

/// What one contact could share with this person.
#[derive(Debug, Serialize)]
struct Person {
    name: String,
    offers: Vec<Theirs>,
}

#[derive(Debug, Serialize)]
struct Theirs {
    offer_id: String,
    kind: String,
    /// `available`, `requested`, `approved`, `active`, `expired` or `denied`.
    state: String,
    /// The models this contact named, when this person asked for the list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    models: Vec<super::HomeServicesModelCatalogEntry>,
}

fn can_be_shared(offer: &HomeServiceOfferSummary) -> Option<usize> {
    [
        super::MODEL_SERVICE_KIND,
        crate::carrier::ENGINE_SERVICE_KIND,
        "remote_exit",
    ]
    .iter()
    .position(|kind| *kind == offer.service_kind)
}

/// All of it, so a person can stop sharing each one. How many hosted models Home
/// keeps has a limit of its own.
fn mine(data_dir: &Path, services: &HomeServicesSummary) -> Vec<Mine> {
    let hosted = crate::api::hosted_model_share_cards(data_dir).unwrap_or_default();
    let shared = services.local_offers.iter().map(|offer| (offer, true));
    let open = services.available_local_offers.iter();
    let mut rows: Vec<_> = shared
        .chain(open.map(|offer| (offer, false)))
        .filter_map(|(offer, shared)| {
            let card = hosted.iter().find(|card| card.offer_id == offer.offer_id);
            let row = Mine {
                offer_id: offer.offer_id.clone(),
                kind: offer.service_kind.clone(),
                name: card.map(|_| offer.display_name.clone()),
                shared,
                terms: card.map(|card| Terms {
                    ack: card.terms_ack.clone(),
                    text: card.terms_summary.clone(),
                }),
            };
            Some(((card.is_some(), can_be_shared(offer)?), row))
        })
        .collect();
    rows.sort_by(|(left, a), (right, b)| left.cmp(right).then_with(|| a.name.cmp(&b.name)));
    let mut mine: Vec<_> = rows.into_iter().map(|(_, row)| row).collect();
    if services.unavailable_engine_shared {
        mine.push(Mine {
            offer_id: crate::carrier::ENGINE_LOCAL_OFFER.into(),
            kind: crate::carrier::ENGINE_SERVICE_KIND.into(),
            name: None,
            shared: true,
            terms: None,
        });
    }
    mine
}

fn list(data_dir: &Path, services: HomeServicesSummary, wanted: &SharingPage) -> Value {
    let mut people: Vec<(bool, String, Person)> = Vec::new();
    let mut set_up_here = Vec::new();
    let asked = services.remote_offers.iter().map(|offer| (offer, true));
    let open = services.available_remote_offers.iter();
    for (offer, asked) in asked.chain(open.map(|offer| (offer, false))) {
        if can_be_shared(offer).is_none() {
            continue;
        }
        let Some(contact) = offer.contact_id.as_deref() else {
            set_up_here.push(offer.display_name.clone());
            continue;
        };
        let theirs = Theirs {
            offer_id: offer.offer_id.clone(),
            kind: offer.service_kind.clone(),
            state: if asked {
                offer.status.as_str()
            } else {
                "available"
            }
            .to_string(),
            models: services
                .model_catalogs
                .get(&offer.offer_id)
                .cloned()
                .unwrap_or_default(),
        };
        match people.iter_mut().find(|(_, id, _)| id == contact) {
            Some((any, _, person)) => {
                *any |= asked;
                person.offers.push(theirs);
            }
            None => people.push((
                asked,
                contact.to_string(),
                Person {
                    name: services
                        .contact_names
                        .get(contact)
                        .cloned()
                        .unwrap_or_default(),
                    offers: vec![theirs],
                },
            )),
        }
    }
    // Whoever this person asked for something comes first.
    people.sort_by(|(asked, id, a), (other, other_id, b)| {
        let order = crate::letter_forms::for_order;
        let names = (order(&a.name), id).cmp(&(order(&b.name), other_id));
        other.cmp(asked).then(names)
    });
    let on_a_page = wanted
        .max
        .map_or(PEOPLE_ON_A_PAGE, |max| max.clamp(1, MOST_PEOPLE_ON_A_PAGE));
    let total = people.len();
    let pages = total.div_ceil(on_a_page).max(1);
    let has = |person: &Person, id: &str| person.offers.iter().any(|offer| offer.offer_id == id);
    let place = (wanted.person.as_deref())
        .and_then(|id| people.iter().position(|(_, _, person)| has(person, id)));
    let page = place.map_or(wanted.page.min(pages - 1), |at| at / on_a_page);
    let mut people: Vec<_> = people
        .into_iter()
        .map(|(_, _, person)| person)
        .skip(page * on_a_page)
        .take(on_a_page)
        .collect();
    for person in &mut people {
        person.offers.sort_by(|a, b| b.kind.cmp(&a.kind));
    }
    set_up_here.truncate(MOST_SET_UP_HERE);
    json!({
        "mine": mine(data_dir, &services),
        "people": people,
        "page": page,
        "pages": pages,
        "total": total,
        "set_up_here": set_up_here,
    })
}

/// Why it did not happen, for the person who reads it.
fn refusal(error: &anyhow::Error) -> Value {
    let kept = error
        .chain()
        .find(|cause| cause.is::<crate::auth::ProtectedRecordKeptElsewhere>());
    let text = error.to_string();
    let says = |part: &str| text.contains(part);
    let (code, message) = if let Some(kept) = kept {
        ("kept_elsewhere", kept.to_string())
    } else if let Some(profile) = super::gateway_home_system::profile_required_message(error) {
        ("profile_required", profile.to_string())
    } else if says("admin passkey required") {
        let who = say!("server.only_an_administrator_of_this_home_can_share");
        ("not_allowed", who.into())
    } else if says("share terms") {
        (
            "terms",
            say!("server.accept_the_terms_of_this_model_first").into(),
        )
    } else if says("catalog") || says("named model") {
        let again = say!("server.this_list_of_models_is_no_longer_current");
        ("models_changed", again.into())
    } else if says("delivery failed") || says("Community") {
        let later = say!("server.the_request_did_not_reach_this_persons_home");
        ("not_delivered", later.into())
    } else {
        tracing::warn!("sharing request failed: {error:#}");
        (
            "failed",
            say!("server.home_could_not_do_this_try_again").into(),
        )
    };
    json!({"status": "error", "code": code, "message": message})
}

/// Home's answer to one call of the Sharing app, for the person who opened it.
pub(in crate::api) async fn answer(
    data_dir: &Path,
    context: &HomeLaunchTokenContext,
    discovery: Option<CollaborationDiscoveryService>,
    registry: Arc<ProviderRegistry>,
    call: &SharingCall,
) -> Value {
    let home = PathBuf::from(data_dir);
    let platform = crate::setup::detect_platform();
    let result = match call {
        SharingCall::List(asked) => {
            sharing_summary(home, context.clone(), discovery, &platform, Some(registry))
                .await
                .map(|services| list(data_dir, services, asked))
        }
        SharingCall::Change(_)
            if super::gateway_guest_saves::is_visitor(data_dir, context.principal_id()) =>
        {
            return json!({"status": "error", "code": "not_allowed",
                "message": super::gateway_guest_saves::REFUSED});
        }
        SharingCall::Change(change) => change_sharing(
            home,
            context.clone(),
            discovery,
            &platform,
            Some(registry),
            change.clone(),
        )
        .await
        .map(|_| json!({})),
    };
    match result {
        Ok(data) => json!({"status": "ok", "data": data}),
        Err(error) => refusal(&error),
    }
}

/// The same two functions with a token, for tests that share and ask without an
/// app. The installed program has no such address.
#[cfg(test)]
pub(super) mod over_http {
    use super::super::*;
    use super::*;

    #[derive(Clone)]
    pub(in crate::api::gateway) struct TestPlatform(pub &'static str);

    pub(in crate::api::gateway) fn routes() -> Router<GatewayState> {
        Router::new()
            .route("/api/apps/services/summary", get(summary))
            .route("/api/apps/services/offers", post(change))
    }

    fn person(state: &GatewayState, headers: &HeaderMap) -> anyhow::Result<HomeLaunchTokenContext> {
        require_home_launch_token_context(&state.data_dir, headers, SERVICES_CAPSULE_ID)
    }

    fn answered(result: anyhow::Result<HomeServicesSummary>) -> Response {
        match result {
            Ok(services) => Json(services).into_response(),
            Err(error) => home_error_response(error),
        }
    }

    async fn summary(
        State(state): State<GatewayState>,
        platform: Option<Extension<TestPlatform>>,
        headers: HeaderMap,
    ) -> Response {
        let discovery = state.collaboration_discovery_service.clone();
        let registry = state.provider_registry.clone();
        let platform = platform.map_or_else(
            crate::setup::detect_platform,
            |Extension(TestPlatform(name))| name.to_owned(),
        );
        match person(&state, &headers) {
            Ok(context) => answered(
                sharing_summary(state.data_dir, context, discovery, &platform, registry).await,
            ),
            Err(error) => home_error_response(error),
        }
    }

    async fn change(
        State(state): State<GatewayState>,
        platform: Option<Extension<TestPlatform>>,
        headers: HeaderMap,
        Json(request): Json<ServicesOfferUpdateRequest>,
    ) -> Response {
        let discovery = state.collaboration_discovery_service.clone();
        let registry = state.provider_registry.clone();
        let platform = platform.map_or_else(
            crate::setup::detect_platform,
            |Extension(TestPlatform(name))| name.to_owned(),
        );
        match person(&state, &headers) {
            Ok(context) => answered(
                change_sharing(
                    state.data_dir,
                    context,
                    discovery,
                    &platform,
                    registry,
                    request,
                )
                .await,
            ),
            Err(error) => home_error_response(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(contact: Option<&str>, kind: &str, status: &str) -> HomeServiceOfferSummary {
        HomeServiceOfferSummary {
            schema: String::new(),
            offer_id: format!("{}:{kind}", contact.unwrap_or("here")),
            service_uri: String::new(),
            service_kind: kind.into(),
            display_name: format!("a {kind}"),
            provider_uri: None,
            provider_label: String::new(),
            policy_summary: "words of the inside".into(),
            status: status.into(),
            enabled: false,
            grant_required: true,
            grant_scope: String::new(),
            capsule_contract: String::new(),
            source: String::new(),
            share_enabled: None,
            runtime_contract: None,
            contact_id: contact.map(str::to_owned),
            capsule_hint: None,
            route: None,
        }
    }

    fn page(page: usize, person: Option<&str>) -> SharingPage {
        SharingPage {
            page,
            person: person.map(str::to_owned),
            max: None,
        }
    }

    fn names(list: &Value) -> Vec<&str> {
        let people = list["people"].as_array().unwrap().iter();
        people.map(|one| one["name"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_name_with_an_accent_stands_beside_its_letter() {
        let home = tempfile::tempdir().unwrap();
        let mut services = HomeServicesSummary::default();
        for name in ["Zoe", "Émile", "Emil"] {
            services
                .contact_names
                .insert(format!("c-{name}"), name.into());
            let open = offer(Some(&format!("c-{name}")), "remote_exit", "requestable");
            services.available_remote_offers.push(open);
        }
        let shown = list(home.path(), services, &page(0, None));
        assert_eq!(names(&shown), ["Emil", "Émile", "Zoe"]);
    }

    /// Four contacts at a time, whoever was asked for something first, and only
    /// what a person can share.
    #[test]
    fn a_page_has_four_contacts_and_finds_one_wherever_they_are() {
        let home = tempfile::tempdir().unwrap();
        let make = || {
            let mut services = HomeServicesSummary::default();
            for name in ["Fay", "bea", "Cid", "Dan", "Eve", "Ann"] {
                services
                    .contact_names
                    .insert(format!("c-{name}"), name.into());
                for kind in [
                    "conversation",
                    "remote_exit",
                    "browser_engine",
                    "remote_model",
                ] {
                    let open = offer(Some(&format!("c-{name}")), kind, "requestable");
                    services.available_remote_offers.push(open);
                }
            }
            let asked = services
                .available_remote_offers
                .iter()
                .position(|offer| offer.offer_id == "c-Fay:remote_exit");
            let mut asked = services.available_remote_offers.remove(asked.unwrap());
            asked.status = "requested".into();
            services.remote_offers.push(asked);
            let set_up = offer(None, "remote_exit", "active");
            services.remote_offers.push(set_up);
            services
        };
        let first = list(home.path(), make(), &page(0, None));
        assert_eq!(names(&first), ["Fay", "Ann", "bea", "Cid"]);
        assert_eq!((&first["page"], &first["pages"]), (&json!(0), &json!(2)));
        assert_eq!(first["set_up_here"], json!(["a remote_exit"]));
        let fay = first["people"][0]["offers"].as_array().unwrap();
        let states: Vec<_> = fay.iter().map(|offer| &offer["state"]).collect();
        assert_eq!(states, ["available", "requested", "available"]);
        assert!(!first.to_string().contains("words of the inside"));
        let last = list(home.path(), make(), &page(9, None));
        assert_eq!(names(&last), ["Dan", "Eve"]);
        assert_eq!(last["page"], 1);
        let eve = list(home.path(), make(), &page(0, Some("c-Eve:remote_model")));
        assert_eq!(names(&eve), ["Dan", "Eve"]);
        let nobody = list(home.path(), make(), &page(1, Some("c-Zoe:remote_model")));
        assert_eq!(nobody["page"], 1);
        // System shows a list that has no pages, and asks for more at once.
        let wide = |number: usize, max: usize| SharingPage {
            max: Some(max),
            ..page(number, None)
        };
        let all = list(home.path(), make(), &wide(0, 100));
        assert_eq!(names(&all), ["Fay", "Ann", "bea", "Cid", "Dan", "Eve"]);
        assert_eq!((&all["pages"], &all["total"]), (&json!(1), &json!(6)));
        let two = list(home.path(), make(), &wide(2, 2));
        assert_eq!(names(&two), ["Dan", "Eve"]);
        assert_eq!(list(home.path(), make(), &wide(0, 0))["pages"], 6);
    }

    /// A person can stop sharing each hosted model, so the list names as many as
    /// Home can keep, and the answer still fits on its way to the app.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_list_names_every_hosted_model_that_home_keeps() {
        use crate::api::model_provider_config::*;
        let home = tempfile::tempdir().unwrap();
        let one = HostedOfferSave {
            provider: HostedAiProvider::Venice,
            api_key: "k",
            model: "m",
            expected_response_model: None,
            privacy: None,
            name: &"\\".repeat(80),
            instance_id: None,
        };
        save_hosted_offer(home.path(), None, one).await.unwrap();
        let saved = load_model_provider_operator_offers(home.path()).unwrap();
        let keep = |count: usize| {
            let mut offers = vec![saved[0].clone(); count];
            for (at, offer) in offers.iter_mut().enumerate() {
                offer["id"] = json!(format!("model:hosted-{at:032x}"));
            }
            seed_model_provider_operator_offers_for_test(home.path(), offers)
        };
        // The first number that Home refuses leaves the one before it in place.
        let most = (1..).find(|count| keep(count + 1).is_err()).unwrap();
        let services = super::super::home_state(home.path()).services;
        let list = list(home.path(), services, &page(0, None));
        let rows = list["mine"].as_array().unwrap().iter();
        assert_eq!(rows.filter(|row| row["name"].is_string()).count(), most);
        assert!(most > 100, "{most}");
        let room = crate::api::home_door::MAX_FRAME_BYTES;
        let size = list.to_string().len();
        assert!(size < room / 2, "{most} models take {size} of {room} bytes");
    }

    #[test]
    fn a_refusal_says_what_happened_in_plain_words() {
        for (error, code) in [
            ("admin passkey required for this", "not_allowed"),
            ("share terms are missing", "terms"),
            (
                "service offer catalog expired; check models again",
                "models_changed",
            ),
            (
                "service access request delivery failed: Carrier peer",
                "not_delivered",
            ),
            ("could not read /home/person/secret", "failed"),
        ] {
            let said = refusal(&anyhow::anyhow!(error));
            assert_eq!(said["code"], code, "{said}");
            let words = said["message"].as_str().unwrap().to_lowercase();
            for word in ["carrier", "network", "internet", "did:", "/home/"] {
                assert!(!words.contains(word), "{words}");
            }
        }
        let missing = super::super::gateway_home_system::sharing_needs_a_profile_for_test();
        assert_eq!(refusal(&missing)["code"], "profile_required");
    }

    #[test]
    fn a_call_is_one_of_the_two_and_has_nothing_else_in_it() {
        let change = json!({"offer_id": "a", "section": "mine", "selected": true});
        assert!(SharingCall::read("list", &json!({})).is_some());
        assert!(SharingCall::read("change", &change).is_some());
        let mut named = change.clone();
        named["principal_id"] = json!("person:other");
        for (operation, request) in [
            ("list", json!({"principal_id": "person:other"})),
            ("change", named),
            ("change", json!({})),
            ("list", json!("text")),
            ("read", json!({})),
        ] {
            assert!(
                SharingCall::read(operation, &request).is_none(),
                "{request}"
            );
        }
    }
}
