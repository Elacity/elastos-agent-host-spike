//! "Who may do what": everybody and every app that can use something of this
//! person or of this Home, in one list, and one press to take it back.
//!
//! The list keeps nothing of its own. Each line is read from the record that
//! decides about that right, and is ended there, with the check that ending it
//! had before: what needed a passkey needs it here. So there is no line
//! without a right. A record that cannot be read is named in `unread`, so the
//! page never shows a shorter list as a complete one.
//!
//! [`list`], [`take_back`], [`allow_after_all`] and [`set_lasts`] know nothing
//! of a page. The routes below are for System's page of today.

use super::*;
use crate::app_answers::{self, Lasts};
use crate::app_right_words::{says, sentence, Part, Right};
use crate::object_store::LibraryContext;
use anyhow::Context as _;
use std::collections::BTreeSet;

/// The passkey step for answers that last. The other direction needs none.
const LASTS_OPERATION: &str = "system.answers.last";
const ALLOW_OPERATION: &str = "system.answers.allow";
#[cfg(any(target_os = "macos", target_os = "linux"))]
const WEB_OPERATION: &str = "system.www.set";

const CHANGED: &str = say!("server.this_changed_meanwhile_look_at_the_list_again");
const STILL_SHARED: &str = say!("server.some_files_are_still_shared_try_again_or_open");
const NOT_ENDED: &str = say!("server.home_could_not_end_everything_try_again");
const ENDED_FOR_NOW: &str = say!("server.ended_for_now_home_cannot_read_what_you");
/// More single files than this stand in one sentence, with their number.
const NAMED_FILES: usize = 3;

#[derive(Serialize)]
pub(super) struct RightsSummary {
    schema: &'static str,
    /// How long a yes to an app counts, when Home can read it, and whether
    /// this person chooses it.
    lasts: Option<Lasts>,
    can_change: bool,
    unused_days: u64,
    rows: Vec<Row>,
    refused: Vec<Refused>,
    /// The parts of the list that Home could not read now.
    unread: Vec<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    App,
    Person,
    Assistant,
    Agent,
    HomeApp,
}

#[derive(Serialize)]
struct Row {
    id: String,
    kind: Kind,
    name: String,
    /// Whether an app or a person chose the name.
    outside: bool,
    /// One of Home's own apps, for its picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<&'static str>,
    /// The key of an app's publisher.
    #[serde(skip_serializing_if = "Option::is_none")]
    maker: Option<String>,
    rights: Vec<RightSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    used_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ends_at: Option<u64>,
    /// Whether the one press is there. An app's own folder goes with the app.
    can_end: bool,
    /// What the passkey signs when it is needed to end this.
    #[serde(skip_serializing_if = "Option::is_none")]
    step_up: Option<StepUp>,
}

#[derive(Serialize)]
struct StepUp {
    operation: &'static str,
    request: serde_json::Value,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Until {
    /// The person takes it back.
    TakenBack,
    AppEnds,
    OneUse,
    /// The app is removed. Nobody else has a use for its own folder.
    AppRemoved,
}

#[derive(Serialize)]
struct RightSummary {
    says: Vec<Part>,
    until: Until,
}

/// A no that counts. Home does not ask again until the person allows it.
#[derive(Serialize)]
struct Refused {
    id: String,
    name: String,
    says: Vec<Part>,
}

fn plain(text: &str) -> Vec<Part> {
    vec![Part::Words(text.into())]
}

fn standing_right(says: Vec<Part>) -> Vec<RightSummary> {
    let until = Until::TakenBack;
    vec![RightSummary { says, until }]
}

fn home_app(id: &str, icon: &'static str, name: &str, says: Vec<Part>) -> Row {
    Row {
        id: id.into(),
        kind: Kind::HomeApp,
        name: name.into(),
        outside: false,
        icon: Some(icon),
        maker: None,
        rights: standing_right(says),
        used_at: None,
        ends_at: None,
        can_end: true,
        step_up: None,
    }
}

/// Everything one app holds for this person: what it can use now, and what
/// they answered for longer.
#[derive(Default)]
struct AppRights {
    live: Vec<AppRight>,
    kept: Vec<app_answers::Kept>,
}

type AppName = (String, String);

fn app_row_id((publisher, app): &AppName) -> String {
    let mut digest = Sha256::new();
    for part in [publisher, app] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    format!("app:{}", &hex::encode(digest.finalize())[..32])
}

fn answers_dir(state: &GatewayState) -> PathBuf {
    crate::runtime::shared_home_bundle_and_trust_dir(&state.data_dir)
}

/// By app. The second value is whether the running apps could be asked.
async fn app_rights(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    kept: &[app_answers::Kept],
) -> (BTreeMap<AppName, AppRights>, bool) {
    let mut apps = BTreeMap::<AppName, AppRights>::new();
    let live = rights_of_running_apps(&state.data_dir, context).await;
    let asked = live.is_ok();
    if let Err(error) = &live {
        tracing::warn!(%error, "the rights of running apps could not be read");
    }
    for right in live.unwrap_or_default() {
        let name = (right.asking.publisher_did.clone(), right.asking.app.clone());
        apps.entry(name).or_default().live.push(right);
    }
    for answer in kept.iter().filter(|answer| answer.allowed) {
        let name = (answer.publisher_did.clone(), answer.app_name.clone());
        apps.entry(name).or_default().kept.push(answer.clone());
    }
    (apps, asked)
}

fn app_row(name: &AppName, held: &AppRights, folder: &str) -> Row {
    let mut rights = Vec::new();
    let mut seen = BTreeSet::new();
    let mut used_at = None;
    for kept in &held.kept {
        seen.insert((kept.resource.as_str(), kept.action.as_str()));
        used_at = used_at.max(Some(kept.used_at));
        rights.push(RightSummary {
            until: Until::TakenBack,
            says: says(&Right {
                resource: &kept.resource,
                action: &kept.action,
                own_place: "",
                folder,
            }),
        });
    }
    // The files that the person chose for the app, one after the other.
    let is_file = |live: &&AppRight| {
        let place = app_answers::place_in(&live.resource, folder);
        live.action == "read"
            && live.duration != "once"
            && place.is_some_and(|it| it.file.is_some())
    };
    let files = held.live.iter().filter(is_file).map(|it| &it.resource);
    let files = files.collect::<BTreeSet<_>>().len();
    if files > NAMED_FILES {
        rights.push(RightSummary {
            until: Until::AppEnds,
            says: plain(&format!(
                say!("server.opens_files_of_your_files"),
                files = files
            )),
        });
    }
    let mut own_folder = false;
    for live in &held.live {
        // Several places in the app's own folder are one line, the last one.
        if !live.asking.place.is_empty() {
            own_folder = true;
            continue;
        }
        let counted = files > NAMED_FILES && is_file(&live);
        if counted || !seen.insert((live.resource.as_str(), live.action.as_str())) {
            continue;
        }
        rights.push(RightSummary {
            until: match live.duration.as_str() {
                "once" => Until::OneUse,
                _ => Until::AppEnds,
            },
            says: says(&Right {
                resource: &live.resource,
                action: &live.action,
                own_place: "",
                folder,
            }),
        });
    }
    let can_end = !rights.is_empty();
    if own_folder {
        rights.push(RightSummary {
            until: Until::AppRemoved,
            says: plain(say!("server.keeps_its_own_files")),
        });
    }
    let maker = crate::crypto::decode_did_key(&name.0).ok();
    Row {
        id: app_row_id(name),
        kind: Kind::App,
        outside: !name.1.is_empty(),
        name: match name.1.as_str() {
            "" => say!("server.an_app").into(),
            app => app.into(),
        },
        icon: None,
        maker: maker.map(|key| crate::publisher_key::fingerprint(&key)),
        rights,
        used_at,
        ends_at: None,
        can_end,
        step_up: None,
    }
}

/// The whole list for the person of `context`.
pub(super) async fn list(state: &GatewayState, context: &HomeLaunchTokenContext) -> RightsSummary {
    let data_dir = &state.data_dir;
    let (dir, now) = (answers_dir(state), now_ts());
    let mut unread = Vec::new();
    let kept = app_answers::kept(&dir, context.principal_id(), now).unwrap_or_else(|error| {
        tracing::warn!(%error, "the kept answers to apps cannot be read");
        unread.push("answers");
        Vec::new()
    });
    let folder = crate::principal_did::folder_of(Some(data_dir), context.principal_id());
    let folder = folder.unwrap_or_default();
    let (apps, asked) = app_rights(state, context, &kept).await;
    if !asked {
        unread.push("apps");
    }
    let mut rows: Vec<Row> = apps
        .iter()
        .map(|(name, held)| app_row(name, held, &folder))
        .collect();
    people_rows(state, context, &mut rows, &mut unread).await;
    let admin = ensure_admin_context(data_dir, context).is_ok();
    if admin {
        assistant_rows(state, context, &mut rows, &mut unread);
        home_app_rows(state, context, &mut rows, &mut unread).await;
    }
    community_row(state, context, &mut rows, &mut unread);
    rows.sort_by_key(|row| row.kind);
    RightsSummary {
        schema: "elastos.rights/v1",
        lasts: app_answers::chosen(&dir),
        can_change: admin,
        unused_days: app_answers::UNUSED_DAYS,
        rows,
        refused: kept
            .into_iter()
            .filter(|answer| !answer.allowed)
            .map(|answer| Refused {
                says: says(&Right {
                    resource: &answer.resource,
                    action: &answer.action,
                    own_place: "",
                    folder: &folder,
                }),
                id: answer.id,
                name: answer.app_name,
            })
            .collect(),
        unread,
    }
}

async fn people_rows(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    rows: &mut Vec<Row>,
    unread: &mut Vec<&'static str>,
) {
    let data_dir = &state.data_dir;
    match super::gateway_home_system::services_people_use(data_dir, context) {
        Ok(grants) => rows.extend(grants.into_iter().map(|grant| Row {
            id: format!("service:{}", grant.request_id),
            kind: Kind::Person,
            name: grant.name,
            outside: true,
            icon: None,
            maker: None,
            rights: standing_right(plain(&format!(
                say!("rights.uses_your_what"),
                what = grant.service
            ))),
            used_at: None,
            ends_at: grant.ends_at,
            can_end: true,
            step_up: None,
        })),
        Err(error) => {
            tracing::warn!(%error, "what people may use of this Home cannot be read");
            unread.push("people");
        }
    }
    let (dir, person) = (data_dir.clone(), context.principal_id().to_owned());
    let shared =
        tokio::task::spawn_blocking(move || crate::library::files_open_to_contacts(&dir, &person));
    match shared.await.map_err(anyhow::Error::from).and_then(|it| it) {
        Ok(files) if files.is_empty() => {}
        Ok(files) => rows.push(Row {
            id: SHARED_FILES.into(),
            kind: Kind::Person,
            name: say!("people.your_contacts").into(),
            outside: false,
            icon: None,
            maker: None,
            rights: standing_right(match files.as_slice() {
                [one] => sentence(
                    say!("rights.can_open_file_which_you_shared"),
                    &[("file", file_name(one))],
                ),
                many => plain(&format!(
                    say!("server.can_open_the_many_files_you_shared"),
                    many = many.len()
                )),
            }),
            used_at: None,
            ends_at: None,
            can_end: true,
            step_up: None,
        }),
        Err(error) => {
            tracing::warn!(%error, "the shared files cannot be read");
            unread.push("files");
        }
    }
    match files_by_person(data_dir, context).await {
        Ok((people, whole)) => {
            if !whole && !unread.contains(&"files") {
                unread.push("files");
            }
            rows.extend(people.into_iter().map(|(person, name, files)| Row {
                id: format!("{PERSON_FILES}:{}", person_id(&person)),
                kind: Kind::Person,
                name,
                outside: true,
                icon: None,
                maker: None,
                rights: standing_right(match files.as_slice() {
                    [one] => sentence(
                        say!("rights.can_open_file_shared_with_this_person"),
                        &[("file", file_name(one))],
                    ),
                    many => plain(&format!(
                        say!("server.can_open_many_files_shared_with_this_person"),
                        many = many.len()
                    )),
                }),
                used_at: None,
                ends_at: None,
                can_end: true,
                step_up: None,
            }))
        }
        Err(error) => {
            tracing::warn!(%error, "the files shared with one person cannot be read");
            if !unread.contains(&"files") {
                unread.push("files");
            }
        }
    }
}

const SHARED_FILES: &str = "shared-files";
const PERSON_FILES: &str = "person-files";

/// Whoever this person shares single files with: the Profile, the name, and the
/// files, each once. The newest share comes first and gives the name. The last value
/// is whether Home could read all of it.
async fn files_by_person(
    data_dir: &std::path::Path,
    context: &HomeLaunchTokenContext,
) -> anyhow::Result<(Vec<(String, String, Vec<String>)>, bool)> {
    let (dir, person) = (data_dir.to_path_buf(), context.principal_id().to_owned());
    let look = move || crate::library::person_share::open_to_people(&dir, &person);
    let mut people = Vec::<(String, String, Vec<String>)>::new();
    let (shares, whole) = tokio::task::spawn_blocking(look).await??;
    for share in shares {
        match people.iter_mut().find(|(did, ..)| *did == share.person) {
            Some((.., files)) if files.contains(&share.object_uri) => {}
            Some((.., files)) => files.push(share.object_uri),
            None => people.push((share.person, share.person_name, vec![share.object_uri])),
        }
    }
    Ok((people, whole))
}

fn person_id(profile_did: &str) -> String {
    hex::encode(Sha256::digest(profile_did.as_bytes()))[..32].to_owned()
}

fn file_name(uri: &str) -> &str {
    uri.rsplit('/').next().unwrap_or(uri)
}

/// What Assistant sends to online models, and the agents that work for the
/// person.
fn assistant_rows(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    rows: &mut Vec<Row>,
    unread: &mut Vec<&'static str>,
) {
    let data_dir = &state.data_dir;
    #[cfg(unix)]
    match owner_hosted_routes(data_dir, context) {
        Ok(routes) => rows.extend(
            routes
                .iter()
                .filter(|route| route.is_approved())
                .map(|route| Row {
                    id: format!("hosted:{}", route.id),
                    kind: Kind::Assistant,
                    rights: standing_right(sentence(
                        say!("rights.sends_what_you_write_to_it_to_provider"),
                        &[("provider", &route.provider)],
                    )),
                    ends_at: route.ends_at(),
                    ..home_app("", "assistant", say!("services.assistant"), Vec::new())
                }),
        ),
        Err(error) => {
            tracing::warn!(%error, "the online models in use cannot be read");
            unread.push("models");
        }
    }
    let Some(proof_binding_id) = context.proof_binding_id() else {
        return;
    };
    let caller = crate::agents::Caller {
        principal_id: context.principal_id(),
        proof_binding_id,
        session_id: context.session_id(),
    };
    let agents = crate::agents::list(data_dir, &caller).unwrap_or_else(|error| {
        unread.extend(agents_unread(&error));
        Vec::new()
    });
    let on = |agent: &crate::agents::AgentView| agent.active && agent.retired_at.is_none();
    rows.extend(agents.into_iter().filter(on).map(|agent| Row {
        id: format!("agent:{}", agent.agent_id),
        kind: Kind::Agent,
        name: agent.display_name,
        outside: true,
        icon: None,
        maker: None,
        rights: standing_right(plain(say!(
            "server.works_for_you_and_asks_you_before_each_plan"
        ))),
        used_at: None,
        ends_at: None,
        can_end: true,
        step_up: None,
    }));
}

/// Under which name the agents are missing in the list. While they are off, and
/// in a Home without them, none can do anything, and none is missing.
fn agents_unread(error: &anyhow::Error) -> Option<&'static str> {
    use crate::agents::{refusal_text, FEATURE_OFF, NOT_A_PERSON, NOT_ENABLED};
    match refusal_text(error).as_deref() {
        Some(NOT_ENABLED | FEATURE_OFF) => None,
        // Home shows them only to a sign-in with the passkey.
        Some(NOT_A_PERSON) => Some("agents_passkey"),
        _ => {
            tracing::warn!(%error, "the agents cannot be read");
            Some("agents")
        }
    }
}

/// The owner's yes to Home's own apps.
async fn home_app_rows(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    rows: &mut Vec<Row>,
    unread: &mut Vec<&'static str>,
) {
    match gateway_browser_internet::standing(state, context).await {
        Ok(None) => {}
        Ok(Some(browser)) => rows.push(Row {
            used_at: crate::right_uses::last(&state.data_dir, gateway_browser_internet::RESOURCE),
            step_up: browser.step_up_request.map(|request| StepUp {
                operation: gateway_browser_internet::REVOKE_OPERATION,
                request,
            }),
            ..home_app(
                &format!("browser:{}", browser.id),
                "browser",
                say!("services.browser"),
                plain(browser.says),
            )
        }),
        Err(error) => {
            tracing::warn!(%error, "whether Browser opens websites cannot be read");
            unread.push("browser");
        }
    }
    match gateway_walletconnect::standing(state, context).await {
        Ok(None) => {}
        Ok(Some((id, request))) => rows.push(Row {
            step_up: Some(StepUp {
                operation: gateway_walletconnect::REVOKE,
                request,
            }),
            ..home_app(
                &format!("walletconnect:{id}"),
                "wallet",
                "WalletConnect",
                plain(say!("server.connects_with_the_wallets_on_your_phone")),
            )
        }),
        Err(error) => {
            tracing::warn!(%error, "whether WalletConnect connects cannot be read");
            unread.push("walletconnect");
        }
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    match crate::carrier_www::get_policy(&state.data_dir) {
        Ok(policy) => rows.extend(web_rows(state, policy).await),
        Err(error) => {
            tracing::warn!(%error, "the web access list cannot be read");
            unread.push("web");
        }
    }
}

/// The addresses on the owner's list, as what the apps do with them.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn web_rows(state: &GatewayState, policy: crate::carrier_www::Policy) -> Vec<Row> {
    if !policy.enabled {
        return Vec::new();
    }
    let Some(listed) = policy.allowed_hosts else {
        let intent = web_intent(false, &[]);
        return vec![Row {
            step_up: Some(intent),
            ..home_app(
                "web:all",
                "system",
                say!("server.the_apps_of_this_home"),
                plain(say!("server.get_what_they_need_from_any_address")),
            )
        }];
    };
    let uses = gateway_web_access::uses(state, &listed).await;
    let row = |id: &str, icon, name: &str, hosts: &[String], says: Vec<Part>| {
        let rest: Vec<String> = listed
            .iter()
            .filter(|host| !hosts.contains(host))
            .cloned()
            .collect();
        (!hosts.is_empty()).then(|| Row {
            step_up: Some(web_intent(true, &rest)),
            ..home_app(id, icon, name, says)
        })
    };
    let mut others = Vec::new();
    for part in sentence(
        say!("rights.get_what_they_need_from_hosts"),
        &[("hosts", "")],
    ) {
        if let Part::Words(_) = part {
            others.push(part);
            continue;
        }
        for (index, host) in uses.others.iter().enumerate() {
            if index > 0 {
                others.push(Part::Words(", ".into()));
            }
            others.push(Part::Outside { name: host.clone() });
        }
    }
    [
        row(
            "web:wallet",
            "wallet",
            say!("shared.wallet"),
            &uses.wallet,
            plain(say!("server.checks_balances_and_prices")),
        ),
        row(
            "web:marketplace",
            "marketplace",
            say!("marketplace.marketplace"),
            &uses.marketplace,
            plain(say!("server.looks_up_items_and_what_you_bought")),
        ),
        row(
            "web:both",
            "system",
            say!("server.wallet_and_marketplace"),
            &uses.both,
            plain(say!("server.check_balances_and_what_you_bought")),
        ),
        row(
            "web:others",
            "system",
            say!("server.other_apps_of_this_home"),
            &uses.others,
            others,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn web_intent(enabled: bool, hosts: &[String]) -> StepUp {
    StepUp {
        operation: WEB_OPERATION,
        request: serde_json::json!({"enabled": enabled, "allowed_hosts": hosts}),
    }
}

fn community_row(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    rows: &mut Vec<Row>,
    unread: &mut Vec<&'static str>,
) {
    let says = match gateway_collaboration_presence::known_community_presence(state, context) {
        Ok(Some("always")) => say!("server.see_your_name_and_when_your_home_is_online"),
        Ok(Some("while_open")) => say!("server.see_your_name_while_community_is_open"),
        Ok(_) => return,
        Err(error) => {
            tracing::warn!(%error, "how Community shows this person cannot be read");
            return unread.push("community");
        }
    };
    rows.push(Row {
        kind: Kind::Person,
        ..home_app(
            "community",
            "chat-room",
            say!("server.people_in_community"),
            plain(says),
        )
    });
}

/// One press on one line. `id` is the line's, and `step_up_token` what the
/// passkey signed, when that line needs it.
pub(super) async fn take_back(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    id: &str,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    let (data_dir, context) = (&state.data_dir, &launch.context);
    let (kind, name) = id.split_once(':').unwrap_or((id, ""));
    match kind {
        "app" => return end_app(state, context, id).await,
        "service" => {
            let told = deny_model_grant_and_settle(
                state.provider_registry.clone(),
                data_dir,
                context,
                state.collaboration_discovery_service.as_ref(),
                name,
            )
            .await;
            // The access ends when that is saved. That the person hears of it
            // is a second step, and can fail while their Home is away.
            let uses = gateway_home_system::services_people_use(data_dir, context)?;
            if uses.iter().any(|one| one.request_id == name) {
                told?;
                anyhow::bail!(CHANGED);
            }
        }
        SHARED_FILES => {
            let registry = state.provider_registry.clone();
            let registry = registry.ok_or_else(|| anyhow::anyhow!("Home is still starting"))?;
            let person = context.principal_id();
            let left =
                crate::library::stop_sharing_with_contacts(data_dir, registry, person).await?;
            anyhow::ensure!(left == 0, STILL_SHARED);
        }
        PERSON_FILES => {
            let registry = state.provider_registry.clone();
            let registry = registry.ok_or_else(|| anyhow::anyhow!("Home is still starting"))?;
            let (people, _) = files_by_person(data_dir, context).await?;
            let person = people.into_iter().find(|(did, ..)| person_id(did) == name);
            let (person, _, files) = person.ok_or_else(|| anyhow::anyhow!(CHANGED))?;
            let library = LibraryContext::existing(data_dir, context.principal_id())?;
            let mut left = false;
            for uri in files {
                use crate::library::person_share::stop;
                if let Err(error) = stop(data_dir, &registry, &library, &uri, &person).await {
                    tracing::warn!(error = %format!("{error:#}"), "a file is still shared");
                    left = true;
                }
            }
            anyhow::ensure!(!left, STILL_SHARED);
        }
        "community" => {
            use crate::collaboration_presence_grant::PresenceDecision::Hidden;
            gateway_collaboration_presence::set_community_presence(state, context, Hidden).await?;
        }
        #[cfg(unix)]
        "hosted" => {
            end_hosted_access(data_dir, context, name).await?;
        }
        "browser" => {
            gateway_browser_internet::turn_off(state, launch, name, step_up_token).await?;
        }
        "walletconnect" => {
            let action = format!("{}{name}", gateway_walletconnect::TURN_OFF);
            gateway_walletconnect::answer(state, launch, &action, step_up_token).await?;
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        "web" => end_web_access(state, launch, id, step_up_token).await?,
        _ => anyhow::bail!(CHANGED),
    }
    Ok(())
}

/// Ends what one app holds: first the kept answers, so that the app gets
/// nothing again, then what it can use now.
async fn end_app(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    id: &str,
) -> anyhow::Result<()> {
    let _press = app_answers::ONE_PRESS.lock().await;
    let (dir, now) = (answers_dir(state), now_ts());
    // An answer that cannot be read gives the app nothing. What it can use now
    // ends all the same.
    let kept = app_answers::kept(&dir, context.principal_id(), now);
    let mut found = false;
    for answer in kept.iter().flatten().filter(|answer| answer.allowed) {
        let name = (answer.publisher_did.clone(), answer.app_name.clone());
        if app_row_id(&name) == id {
            app_answers::take_back(&dir, context.principal_id(), &answer.id, now)?;
            found = true;
        }
    }
    // Asked only now, so that what the app got from such an answer until the
    // last moment is there too.
    let (apps, asked) = app_rights(state, context, &[]).await;
    let held = apps.into_iter().find(|(name, _)| app_row_id(name) == id);
    anyhow::ensure!(found || held.is_some(), CHANGED);
    let (_, held) = held.unwrap_or_default();
    anyhow::ensure!(
        asked,
        say!("server.the_app_gets_this_no_more_when_it_starts")
    );
    // Its own folder belongs to the app until the app is removed.
    let ends = held.live.iter().filter(|it| it.asking.place.is_empty());
    let mut failed = BTreeSet::new();
    for right in ends {
        if let Err(error) = end_right_of_running_app(&state.data_dir, right).await {
            tracing::warn!(%error, "a right of a running app did not end");
            failed.insert(right.request_id.as_str());
        }
    }
    if !failed.is_empty() {
        // It can have ended by itself meanwhile, with its app.
        let left = rights_of_running_apps(&state.data_dir, context).await;
        let ended = left.is_ok_and(|all| !all.iter().any(|it| failed.contains(&*it.request_id)));
        anyhow::ensure!(ended, NOT_ENDED);
    }
    kept.context(ENDED_FOR_NOW)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn end_web_access(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    id: &str,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    let home = &state.data_dir;
    gateway_home_system::require_admin_principal(
        &home_launch_auth_data_dir(home),
        &launch.context,
    )?;
    let policy = crate::carrier_www::get_policy(home)?;
    let before = (policy.enabled, policy.allowed_hosts.clone());
    let rows = web_rows(state, policy).await;
    let row = rows.into_iter().find(|row| row.id == id);
    let intent = row.and_then(|row| row.step_up);
    let request = intent.ok_or_else(|| anyhow::anyhow!(CHANGED))?.request;
    let hosts = serde_json::from_value(request["allowed_hosts"].clone())?;
    let enabled = request["enabled"] == true;
    let token = step_up_token.unwrap_or_default();
    // Written only when the passkey signed exactly the list that is left, and
    // nobody changed the list since it was read.
    let saved = crate::carrier_www::set_policy_if(home, enabled, hosts, || {
        let policy = crate::carrier_www::get_policy(home)?;
        if (policy.enabled, policy.allowed_hosts) != before {
            return Ok(false);
        }
        consume_passkey_step_up_token(home, token, launch, 180, WEB_OPERATION, &request)?;
        Ok(true)
    })?;
    anyhow::ensure!(saved.is_some(), CHANGED);
    Ok(())
}

/// "Allow after all": the person changes their mind about a no.
pub(super) fn allow_after_all(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    id: &str,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    crate::api::auth_gateway::wallet_action_approval(
        state,
        launch,
        step_up_token,
        ALLOW_OPERATION,
        &serde_json::json!({"id": id}),
    )?;
    let (dir, person) = (answers_dir(state), launch.context.principal_id());
    let allowed = app_answers::allow_after_all(&dir, person, id, now_ts())?;
    anyhow::ensure!(allowed, CHANGED);
    Ok(())
}

/// The owner chooses how long answers count on this Home. That they last is a
/// wider yes, so a passkey confirms it.
pub(super) fn set_lasts(
    state: &GatewayState,
    launch: &RequiredHomeLaunchToken,
    lasts: Lasts,
    step_up_token: Option<&str>,
) -> anyhow::Result<()> {
    let home = &state.data_dir;
    ensure_admin_context(home, &launch.context)?;
    let dir = home_launch_auth_data_dir(home);
    gateway_home_system::require_admin_principal(&dir, &launch.context)?;
    if lasts == Lasts::UntilTakenBack {
        consume_passkey_step_up_token(
            home,
            step_up_token.unwrap_or_default(),
            launch,
            180,
            LASTS_OPERATION,
            &serde_json::json!({"lasts": lasts}),
        )?;
    }
    app_answers::set_lasts(&answers_dir(state), lasts, now_ts())
}

fn from_system(
    state: &GatewayState,
    headers: &HeaderMap,
) -> anyhow::Result<RequiredHomeLaunchToken> {
    require_home_launch_token_binding(&state.data_dir, headers, &[SYSTEM_CAPSULE_ID])
}

async fn answered(
    state: &GatewayState,
    launch: anyhow::Result<RequiredHomeLaunchToken>,
) -> Response {
    match launch {
        Ok(launch) => Json(list(state, &launch.context).await).into_response(),
        Err(error) => system_error_response(error),
    }
}

/// GET /api/apps/system/rights
pub(super) async fn system_rights(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    answered(&state, from_system(&state, &headers)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RightRequest {
    id: String,
    #[serde(default)]
    step_up_token: Option<String>,
}

/// POST /api/apps/system/rights/take-back. The answer is the list as it is now.
pub(super) async fn system_rights_take_back(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<RightRequest>,
) -> Response {
    let done = async {
        let launch = from_system(&state, &headers)?;
        let token = request.step_up_token.as_deref();
        take_back(&state, &launch, &request.id, token).await?;
        Ok(launch)
    };
    answered(&state, done.await).await
}

/// POST /api/apps/system/rights/allow
pub(super) async fn system_rights_allow(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<RightRequest>,
) -> Response {
    let done = from_system(&state, &headers).and_then(|launch| {
        let token = request.step_up_token.as_deref();
        allow_after_all(&state, &launch, &request.id, token).map(|()| launch)
    });
    answered(&state, done).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LastsRequest {
    lasts: Lasts,
    #[serde(default)]
    step_up_token: Option<String>,
}

/// POST /api/apps/system/rights/lasts
pub(super) async fn system_rights_lasts(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(request): Json<LastsRequest>,
) -> Response {
    let done = from_system(&state, &headers).and_then(|launch| {
        let token = request.step_up_token.as_deref();
        set_lasts(&state, &launch, request.lasts, token).map(|()| launch)
    });
    answered(&state, done).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few chosen files stand there by name. Many are one sentence, and
    /// every other right of the app keeps its own.
    #[test]
    fn many_chosen_files_are_one_sentence() {
        let right = |resource: &str, action: &str| AppRight {
            principal_did: None,
            request_id: String::new(),
            session_id: "run-1".into(),
            resource: format!("localhost://Users/0123456789abcdef/{resource}"),
            action: action.into(),
            duration: "session".into(),
            asking: Default::default(),
        };
        let row = |files: usize| {
            let mut live = vec![right("Cooking/*", "write")];
            live.extend((0..files).map(|n| right(&format!("Pictures/{n}.jpg"), "read")));
            let name = ("did:key:maker".into(), "recipes".into());
            let kept = Vec::new();
            let row = app_row(&name, &AppRights { live, kept }, "0123456789abcdef");
            assert!(row.can_end);
            serde_json::to_value(row.rights).unwrap()
        };
        let folder = serde_json::json!(["Saves in your ", {"name": "Cooking"}, " folder."]);
        let few = row(NAMED_FILES);
        assert_eq!(few.as_array().unwrap().len(), 1 + NAMED_FILES, "{few}");
        assert_eq!(few[1]["says"][1], serde_json::json!({"name": "0.jpg"}));
        assert_eq!(
            row(20),
            serde_json::json!([
                {"says": ["Opens 20 of your files."], "until": "app_ends"},
                {"says": folder, "until": "app_ends"},
            ])
        );
    }
}
