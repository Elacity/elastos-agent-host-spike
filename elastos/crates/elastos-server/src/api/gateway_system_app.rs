//! What the System app may ask of Home, and what Home answers.
//!
//! The app shows a person how their Home is set up and changes what needs no
//! passkey. It runs in a process of its own and knows nobody. Its calls come in
//! through [`home_door`](crate::api::home_door), which knows the person from the
//! launch.
//!
//! Each call is one of Home's own routes for System, asked in this process for
//! that person. So the same checks and the same audit apply as before, and there
//! is one way to do each thing. An answer has only the fields named here: no
//! token, no address of a page, no place on the disk.
//!
//! Passkeys, the Recovery Kit, the passphrase, updates, keys for hosted models
//! and starting an agent are not in this list. Home does them in its own pages.

use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::Json;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{GatewayState, HomeLaunchTokenContext, SYSTEM_CAPSULE_ID};

/// The largest body of a route that is read here. The list of parts is the
/// longest one.
const MOST_BYTES: usize = 8 * 1024 * 1024;
/// Rows of one answer. An answer has to fit the 256 KiB of one frame.
const MOST_ROWS: usize = 200;
/// The largest background picture, as on the page.
const MOST_PICTURE: usize = 5 * 1024 * 1024;
/// How the name of the picture behind the desktop begins.
pub(super) const BACKGROUND: &str = "background:";
const MOST_PICTURE_PART: usize = 160 * 1024;
const MOST_TEXT: usize = 2_000;

/// Everything the app can ask. A call that is not here does not exist.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SystemCall {
    Look(Look),
    Change(Change),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Look {
    /// The person, the kit, the passphrase, the update and every switch.
    Home,
    Views,
    Models,
    Agents,
    Chains,
    Chain {
        id: String,
    },
    /// The apps and services of this Home, a part of the list at a time.
    Parts {
        from: usize,
        max: usize,
        #[serde(default)]
        find: String,
    },
    Part {
        id: String,
    },
    /// What an operation of a service would need.
    Plan {
        id: String,
        operation: String,
    },
    /// Speed and memory readings for About this Home.
    Speed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    View {
        id: String,
    },
    /// How strong the contrast over the background is, in hundredths.
    Contrast {
        on: bool,
        strength: u8,
    },
    /// One part of a background picture. The last one puts it in place.
    Picture {
        kind: String,
        total: usize,
        from: usize,
        data: String,
    },
    NoPicture,
    Community {
        joined: bool,
    },
    Presence {
        mode: String,
    },
    /// Whether Home looks for updates by itself.
    Checks {
        on: bool,
    },
    Agent {
        id: String,
        on: bool,
    },
    StopAgent {
        id: String,
    },
    NewAgent {
        name: String,
        app: String,
        request: String,
    },
    StopSharing {
        id: String,
    },
    Chain {
        id: String,
        action: String,
    },
    /// Puts the question whether an operation may run into Inbox.
    AskApproval {
        id: String,
        operation: String,
    },
}

impl SystemCall {
    /// The call an app wrote, or `None` when it is not in the list.
    pub(crate) fn read(operation: &str, request: &Value) -> Option<Self> {
        match operation {
            "look" => Look::deserialize(request).ok().map(Self::Look),
            "change" => Change::deserialize(request).ok().map(Self::Change),
            _ => None,
        }
    }
}

/// The parts of a background picture that are here so far. It belongs to one
/// launch of the app and ends with it.
pub(crate) type PictureParts = Arc<Mutex<Vec<u8>>>;

/// Why a route did not do it.
#[derive(Debug)]
struct Refused {
    status: StatusCode,
    text: String,
}

type Answered = Result<Value, Refused>;

struct Asker<'a> {
    state: &'a GatewayState,
    headers: HeaderMap,
}

/// Home's answer to one call of this run of the System app.
pub(in crate::api) async fn answer_run(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    picture: &PictureParts,
    call: &SystemCall,
    launch: &str,
) -> Value {
    super::in_system_run(launch, answer(state, context, picture, call)).await
}

/// Home's answer to one call of the System app, for the person who opened it.
pub(in crate::api) async fn answer(
    state: &GatewayState,
    context: &HomeLaunchTokenContext,
    picture: &PictureParts,
    call: &SystemCall,
) -> Value {
    if matches!(call, SystemCall::Change(_))
        && super::gateway_guest_saves::is_visitor(&state.data_dir, context.principal_id())
    {
        return refusal("not_allowed", super::gateway_guest_saves::REFUSED);
    }
    let token = super::issue_home_projection_launch_token_with_context(
        &state.data_dir,
        SYSTEM_CAPSULE_ID,
        SYSTEM_CAPSULE_ID,
        context,
    );
    // As the frame of Home's own page, which has no origin of its own.
    let mut headers = HeaderMap::new();
    headers.insert("host", HeaderValue::from_static("localhost"));
    headers.insert("origin", HeaderValue::from_static("null"));
    match token.map(|token| HeaderValue::from_str(&token)) {
        Ok(Ok(token)) => headers.insert("x-elastos-home-token", token),
        _ => {
            return refusal(
                "signed_out",
                say!("server.sign_in_to_home_again_then_open_system"),
            )
        }
    };
    let asker = Asker { state, headers };
    let result = match call {
        SystemCall::Look(look) => asker.look(look).await,
        SystemCall::Change(change) => asker.change(change, picture).await,
    };
    match result {
        Ok(data) => json!({"status": "ok", "data": data}),
        Err(refused) => {
            let admin = super::require_admin_signin_principal(&state.data_dir, context);
            refused.for_a_person(call, admin.is_ok())
        }
    }
}

fn refusal(code: &str, message: &str) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

impl Refused {
    fn new(status: StatusCode, text: impl Into<String>) -> Self {
        let text = text.into();
        Self { status, text }
    }

    /// What happened, in words for the person. The words of a route are passed
    /// on only when Home wrote them for people. A route refuses a guest and an
    /// admin who signed in with a wallet in the same words, so `admin` says
    /// which of the two it is.
    fn for_a_person(&self, call: &SystemCall, admin: bool) -> Value {
        let says = |part: &str| self.text.contains(part);
        if says("passkey step-up") || says("fresh passkey") || says("Confirm this change") {
            return refusal(
                "passkey",
                say!("server.this_needs_your_passkey_go_on_in_homes_own"),
            );
        }
        if matches!(
            self.status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            if admin {
                return refusal(
                    "passkey",
                    say!("server.this_needs_your_passkey_sign_in_to_home_with"),
                );
            }
            return refusal(
                "not_allowed",
                say!("server.only_an_admin_of_this_home_can_change_this"),
            );
        }
        let own_words = [
            say!("server.community_is_unavailable_on_this_home"),
            say!("server.community_presence_is_not_available_on_this"),
            say!("server.home_is_finishing_the_update"),
        ];
        if let Some(words) = own_words.iter().find(|words| says(words)) {
            return refusal("unavailable", words);
        }
        if matches!(call, SystemCall::Change(Change::Picture { .. }))
            && self.status.is_client_error()
        {
            return refusal(
                "picture",
                say!("server.choose_a_png_jpeg_webp_or_gif_picture_under_5"),
            );
        }
        if let SystemCall::Change(
            Change::Agent { .. } | Change::StopAgent { .. } | Change::NewAgent { .. },
        ) = call
        {
            if let Some(reason) = agent_reason(&self.text) {
                return refusal("agent", &reason);
            }
        }
        tracing::warn!(status = %self.status, why = %self.text, "a request of System failed");
        refusal("failed", say!("server.home_could_not_do_this_try_again"))
    }
}

/// The sentence of an agents route, which is written for the owner.
fn agent_reason(text: &str) -> Option<String> {
    let body: Value = serde_json::from_str(text).ok()?;
    let reason = body["reason"].as_str()?.trim();
    (!reason.is_empty() && reason.len() <= 400).then(|| reason.to_string())
}

/// The JSON of a route, or what it refused.
async fn read(response: Response) -> Answered {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), MOST_BYTES)
        .await
        .map_err(|error| Refused::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes);
        let end = text
            .char_indices()
            .nth(MOST_TEXT)
            .map_or(text.len(), |at| at.0);
        return Err(Refused::new(status, &text[..end]));
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| Refused::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn text(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default().trim();
    let end = text
        .char_indices()
        .nth(MOST_TEXT)
        .map_or(text.len(), |at| at.0);
    text[..end].to_string()
}

fn is(value: &Value) -> bool {
    value.as_bool() == Some(true)
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn texts(value: &Value) -> Vec<String> {
    list(value)
        .map(text)
        .filter(|one| !one.is_empty())
        .collect()
}

impl Asker<'_> {
    fn at(&self) -> (State<GatewayState>, HeaderMap) {
        (State(self.state.clone()), self.headers.clone())
    }

    /// One operation of a service, as `/api/provider/<scheme>/<operation>`.
    async fn provider(&self, scheme: &str, operation: &str, body: Value) -> Answered {
        let (state, headers) = self.at();
        let path = AxumPath((scheme.to_string(), operation.to_string()));
        let body = Bytes::from(body.to_string());
        let answer = read(super::gateway_provider_proxy(state, path, headers, body).await).await?;
        match answer["status"].as_str() {
            Some("error") => Err(Refused::new(
                StatusCode::BAD_GATEWAY,
                text(&answer["message"]),
            )),
            _ if answer["data"].is_object() => Ok(answer["data"].clone()),
            _ => Ok(answer),
        }
    }

    async fn look(&self, look: &Look) -> Answered {
        match look {
            Look::Home => self.home().await,
            Look::Views => self.views().await,
            Look::Models => self.models().await,
            Look::Agents => self.agents().await,
            Look::Speed => self.speed().await,
            Look::Chains => {
                let data = self.provider("chain", "networks", json!({})).await?;
                Ok(chains(&data))
            }
            Look::Chain { id } => self.chain(id).await,
            Look::Parts { from, max, find } => {
                let data = self.provider("inspect", "capsules", json!({})).await?;
                Ok(parts(&data, *from, *max, find))
            }
            Look::Part { id } => {
                let (part, all) = tokio::join!(
                    self.provider("inspect", "capsule", json!({"id": id})),
                    self.provider("inspect", "capsules", json!({})),
                );
                Ok(part_detail(&part?, &all?))
            }
            Look::Plan { id, operation } => {
                let body = json!({"id": id, "operation": operation});
                let plan = self.provider("inspect", "plan", body).await?;
                plan_detail(&plan)
            }
        }
    }

    async fn speed(&self) -> Answered {
        let (state, headers) = self.at();
        let report = read(super::system_speed(state, headers).await).await?;
        let rows: Vec<Value> = list(&report["rows"])
            .take(8)
            .map(|row| {
                json!({
                    "limit": text(&row["limit"]),
                    "title": text(&row["title"]),
                    "unit": text(&row["unit"]),
                    "value": row["value"].as_f64(),
                    "most": row["most"].as_f64().unwrap_or(0.0),
                    "state": text(&row["state"]),
                })
            })
            .collect();
        Ok(json!({
            "rows": rows,
            "has_programs": list(&report["programs"]).next().is_some(),
        }))
    }

    async fn home(&self) -> Answered {
        let (state, headers) = self.at();
        let summary = read(super::system_summary(state, headers).await).await?;
        let (state, headers) = self.at();
        let community = super::system_community_membership_get(state, headers);
        let (state, headers) = self.at();
        let presence = super::system_community_presence_get(state, headers);
        let (state, headers) = self.at();
        let kit = crate::api::auth_gateway::recovery_status(state, headers, whole_kit());
        let (state, headers) = self.at();
        let passkeys = crate::api::auth_gateway::passkey_list(state, headers);
        let (state, headers) = self.at();
        let connection = super::gateway_home_connection::read(state, headers);
        let (community, presence, kit, passkeys, connection) =
            tokio::join!(community, presence, kit, passkeys, connection);
        #[cfg(unix)]
        let lock =
            read(crate::api::home_lock_gateway::lock_status(State(self.state.clone())).await).await;
        #[cfg(not(unix))]
        let lock: Answered = Err(Refused::new(StatusCode::NOT_IMPLEMENTED, ""));
        let connection = read(connection).await;
        // A part that cannot be read is said to be so; the others are shown.
        let mut seen = home(
            &summary,
            read(community).await.ok().as_ref(),
            read(presence).await.ok().as_ref(),
            read(kit).await.ok().as_ref(),
            read(passkeys).await.ok().as_ref(),
            lock.ok().as_ref(),
        );
        // Keep a missing destination distinct from a failed read.
        let owner = seen["you"]["role"] == "admin";
        let without_people =
            list(&summary["left_out"]).any(|part| part == crate::release_left_out::PEOPLE);
        seen["connection"] = match connection {
            Ok(view) => connection_now(&view),
            Err(no) if no.status == StatusCode::NOT_FOUND || (owner && without_people) => {
                json!({"now": "unavailable"})
            }
            Err(no) if owner && no.status == StatusCode::FORBIDDEN => json!({"now": "passkey"}),
            Err(_) => Value::Null,
        };
        let (section, _) = super::gateway_home_number::section(&self.state.data_dir, &self.headers);
        seen["device"]["number_section"] = json!(section);
        // Older versions of System read only the on/off flag.
        seen["device"]["numbers"] = json!(matches!(section, "here" | "home" | "connection"));
        Ok(seen)
    }

    async fn views(&self) -> Answered {
        let (state, headers) = self.at();
        let views = read(super::home_active_shell_get(state, headers).await).await?;
        let rows = list(&views["candidates"]).filter_map(|view| {
            let id = text(&view["name"]);
            (!id.is_empty() && id != super::HOME_CAPSULE_ID).then(|| {
                json!({"id": id, "name": text(&view["title"]),
                    "about": text(&view["description"]),
                    "can_open": view["launchable"].as_bool() != Some(false)})
            })
        });
        Ok(json!({"active": text(&views["active"]),
            "views": rows.take(MOST_ROWS).collect::<Vec<_>>()}))
    }

    async fn models(&self) -> Answered {
        let (state, headers) = self.at();
        let catalog = super::capsule_catalog(state, headers);
        let (state, headers) = self.at();
        let hosted = super::gateway_home_system_ai_provider::system_ai_provider_get(state, headers);
        let (catalog, hosted) = tokio::join!(catalog, hosted);
        let catalog = read(catalog).await.ok();
        // A guest of this Home may not see the hosted models. That is no fault.
        let hosted = match read(hosted).await {
            Ok(hosted) => Some(hosted),
            Err(refused) if refused.status == StatusCode::FORBIDDEN => None,
            Err(refused) => return Err(refused),
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let web = {
            use axum::response::IntoResponse;
            let (state, headers) = self.at();
            let policy = super::gateway_home_system_www::read(state, headers).await;
            read(policy.into_response()).await.ok()
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let web: Option<Value> = None;
        Ok(models(catalog.as_ref(), hosted.as_ref(), web.as_ref()))
    }

    async fn agents(&self) -> Answered {
        let (state, headers) = self.at();
        let agents = read(super::agents_list(state, headers).await).await;
        let (state, headers) = self.at();
        let apps = super::agents_apps(state, headers).await;
        let apps = read(apps).await.ok();
        Ok(agents_answer(agents, apps.as_ref()))
    }

    async fn chain(&self, id: &str) -> Answered {
        let body = json!({"network": id});
        let control = json!({"network": id, "action": "status"});
        let (status, control) = tokio::join!(
            self.provider("chain", "status", body),
            self.provider("chain", "node_lifecycle", control),
        );
        Ok(chain_state(id, status.ok().as_ref(), control.ok().as_ref()))
    }

    async fn change(&self, change: &Change, picture: &PictureParts) -> Answered {
        let (state, headers) = self.at();
        match change {
            Change::View { id } => {
                let body = Json(from_json(json!({"active": id}))?);
                read(super::home_active_shell_update(state, headers, body).await).await?;
                self.views().await
            }
            Change::Contrast { on, strength } => {
                let strength = f64::from((*strength).min(80)) / 100.0;
                let body = Json(from_json(json!({"enabled": on, "opacity": strength}))?);
                let saved = super::system_background_overlay_update(state, headers, body).await;
                Ok(background(&read(saved).await?))
            }
            Change::Picture {
                kind,
                total,
                from,
                data,
            } => {
                let whole = add_part(picture, kind, *total, *from, data)?;
                let Some(whole) = whole else {
                    return Ok(json!({"here": from + part_length(data)}));
                };
                let mut headers = headers;
                let kind = HeaderValue::from_str(kind)
                    .map_err(|_| Refused::new(StatusCode::BAD_REQUEST, "background image"))?;
                headers.insert("content-type", kind);
                let saved = super::system_background_image_update(state, headers, whole.into());
                Ok(background(&read(saved.await).await?))
            }
            Change::NoPicture => {
                let saved = super::system_background_image_reset(state, headers).await;
                Ok(background(&read(saved).await?))
            }
            Change::Community { joined } => {
                let body = Json(from_json(json!({"joined": joined}))?);
                let saved = super::system_community_membership_update(state, headers, body).await;
                Ok(community(&read(saved).await?))
            }
            Change::Presence { mode } => {
                let body = Json(from_json(json!({"mode": mode}))?);
                let saved = super::system_community_presence_update(state, headers, body).await;
                Ok(presence(&read(saved).await?))
            }
            Change::Checks { on } => {
                let body = Json(from_json(json!({"enabled": on}))?);
                let saved = super::gateway_update_notice::set_background(state, headers, body);
                Ok(checks(&read(saved.await).await?))
            }
            Change::Agent { id, on } => {
                let body = Bytes::from(json!({"agent_id": id, "active": on}).to_string());
                read(super::agents_activate(state, headers, body).await).await?;
                self.agents().await
            }
            Change::StopAgent { id } => {
                let body = Bytes::from(json!({"agent_id": id}).to_string());
                let stopped = read(super::agents_stop(state, headers, body).await).await?;
                let mut now = self.agents().await?;
                now["stopping"] = json!(list(&stopped["stopping"]).next().is_some());
                now["unknown"] = list(&stopped["unknown"])
                    .take(MOST_ROWS)
                    .map(|step| {
                        json!({"step": text(&step["request_id"]), "end": text(&step["outcome"])})
                    })
                    .collect();
                Ok(now)
            }
            Change::NewAgent { name, app, request } => {
                let body = json!({"display_name": name, "agent_host": app, "request_id": request});
                let body = Bytes::from(body.to_string());
                read(super::agents_create(state, headers, body).await).await?;
                self.agents().await
            }
            Change::StopSharing { id } => {
                let body = Json(from_json(json!({"id": id, "enabled": false}))?);
                let stop = super::gateway_home_system_ai_provider::system_ai_provider_share(
                    state, headers, body,
                );
                read(stop.await).await?;
                self.models().await
            }
            Change::Chain { id, action } => {
                if !["start", "stop", "restart"].contains(&action.as_str()) {
                    return Err(Refused::new(StatusCode::BAD_REQUEST, "no such action"));
                }
                let body = json!({"network": id, "action": action});
                self.provider("chain", "node_lifecycle", body).await?;
                self.chain(id).await
            }
            Change::AskApproval { id, operation } => {
                let body = json!({"id": id, "operation": operation, "request": {}});
                let asked = self.provider("inspect", "request_act", body).await?;
                approval_is_asked(&asked, id, operation)
            }
        }
    }
}

/// The status of the kit with the kits that are still on this computer and the
/// records of a maker, as Home's own page asks for it.
fn whole_kit() -> axum::extract::Query<crate::api::auth_gateway::RecoveryStatusQuery> {
    axum::extract::Query::try_from_uri(&axum::http::Uri::from_static(
        "/?include_local_archive=true",
    ))
    .unwrap_or_default()
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refused> {
    serde_json::from_value(value)
        .map_err(|error| Refused::new(StatusCode::BAD_REQUEST, error.to_string()))
}

fn part_length(data: &str) -> usize {
    data.len() / 4 * 3 - data.bytes().rev().take_while(|byte| *byte == b'=').count()
}

/// Puts one part behind the ones that are here. The whole picture comes back
/// with the last one.
fn add_part(
    picture: &PictureParts,
    kind: &str,
    total: usize,
    from: usize,
    data: &str,
) -> Result<Option<Vec<u8>>, Refused> {
    let wrong =
        |why: &str| Refused::new(StatusCode::BAD_REQUEST, format!("background image: {why}"));
    if !["image/png", "image/jpeg", "image/webp", "image/gif"].contains(&kind) {
        return Err(wrong("kind"));
    }
    if total == 0 || total > MOST_PICTURE {
        return Err(wrong("size"));
    }
    let part = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| wrong("part"))?;
    let mut here = picture.lock().unwrap_or_else(|broken| broken.into_inner());
    if from == 0 {
        here.clear();
    }
    if part.is_empty() || part.len() > MOST_PICTURE_PART || from != here.len() {
        here.clear();
        return Err(wrong("order"));
    }
    if here.len() + part.len() > total {
        here.clear();
        return Err(wrong("size"));
    }
    here.extend_from_slice(&part);
    Ok((here.len() == total).then(|| std::mem::take(&mut *here)))
}

fn home(
    summary: &Value,
    membership: Option<&Value>,
    shown: Option<&Value>,
    kit: Option<&Value>,
    passkeys: Option<&Value>,
    lock: Option<&Value>,
) -> Value {
    let identity = &summary["identity"];
    let access = &summary["access"];
    let role = if access["role"].as_str() == Some("admin") {
        "admin"
    } else {
        "guest"
    };
    let source = &summary["source"];
    let owners = lock.filter(|_| role == "admin");
    json!({
        "you": you(summary, role, passkeys),
        "storage": summary["storage"],
        "kit": recovery_kit(identity, kit),
        "passphrase": passphrase(lock),
        // How well this Home is locked is its owner's to know.
        "opens_by_itself": owners.is_some_and(|lock| is(&lock["opens_by_itself"])),
        "not_covered": owners.map(|lock| text(&lock["not_covered"])).unwrap_or_default(),
        "device": {
            "id": text(&identity["device_did"]),
            "version": text(&summary["runtime"]["version"]),
            "installed": text(&source["installed_version"]),
            "start_with_computer": summary["runtime"]["start_with_computer"],
        },
        "source": {
            "configured": is(&source["configured"]),
            "channel": text(&source["channel"]),
            "development": source["mode"].as_str() == Some("development"),
            "checks": is(&source["update_checks_allowed"]),
        },
        "update": update(&summary["runtime_update"]),
        "guests": {
            "on": is(&access["guest_registration_enabled"]),
            "can_change": role == "admin",
        },
        "community": membership.map(community),
        "presence": shown.map(presence),
        "appearance": appearance(&summary["appearance"]),
        "background": background(&summary["appearance"]),
        // Whoever may not manage agents has no page for them.
        "agents": role == "admin" && crate::agents::build_allows(),
    })
}

fn you(summary: &Value, role: &str, passkeys: Option<&Value>) -> Value {
    let live = |row: &&Value| row["revoked_at"].is_null();
    let rows: Vec<_> = passkeys
        .into_iter()
        .flat_map(|answer| list(&answer["passkeys"]))
        .filter(live)
        .collect();
    // Whichever way they signed in: a wallet is no row of this list.
    let me = &summary["authority"]["principal_id"];
    let of_mine = |row: &&&Value| row["principal_id"] == *me;
    let people: std::collections::BTreeSet<_> =
        rows.iter().map(|row| text(&row["principal_id"])).collect();
    // One row for each account, in the order of the list: who it is, never by a
    // number of Home.
    let mut accounts: Vec<(&Value, Value)> = Vec::new();
    for row in &rows {
        let id = &row["principal_id"];
        let used = row["last_used_at"].as_u64().unwrap_or(0);
        match accounts.iter_mut().find(|(known, _)| *known == id) {
            Some((_, account)) => {
                account["passkeys"] = json!(account["passkeys"].as_u64().unwrap_or(0) + 1);
                account["used"] = json!(account["used"].as_u64().unwrap_or(0).max(used));
            }
            None => accounts.push((
                id,
                json!({"name": text(&row["display_name"]), "me": id == me, "passkeys": 1,
                    "admin": row["role"].as_str() == Some("admin"), "used": used}),
            )),
        }
    }
    let accounts = accounts.into_iter().map(|(_, account)| account);
    json!({
        "name": text(&summary["identity"]["profile"]["display_name"]),
        "role": role,
        "passkeys": passkeys.map(|_| rows.iter().filter(of_mine).count()),
        "accounts": passkeys.map(|_| people.len()),
        "people": accounts.take(MOST_ROWS).collect::<Vec<_>>(),
    })
}

/// How far the person's Recovery Kit is, in one word, and what else needs them.
fn recovery_kit(identity: &Value, status: Option<&Value>) -> Value {
    let profile = &identity["profile_readiness"];
    let readiness = profile["status"].as_str().unwrap_or_default();
    let known = profile["schema"].as_str() == Some("elastos.profile.readiness/v1")
        && ["ready", "setup_required"].contains(&readiness);
    let Some(status) = status.filter(|_| known) else {
        return json!({"state": "unavailable"});
    };
    let needs = |action: &str| list(&status["required_actions"]).any(|one| one == action);
    let files = status["objects_needing_attention_count"].as_u64();
    let attention = json!({
        "unfinished": needs("finish_interrupted_principal_root_migration"),
        "unencrypted": needs("migrate_declared_plaintext_objects"),
        "wallet_unread": needs("check_wallet_keys"),
        "files": files.unwrap_or(0),
    });
    let records = maker_records(&status["creator_kit_coverage"]);
    let any = !records.is_null()
        || list_values(&attention).any(|value| is(value) || value.as_u64() > Some(0));
    let saved = is(&status["recovery_configured"]);
    let lost = needs("recover_profile_from_kit");
    // A new Profile would make another person of somebody whose kit is not all
    // in yet, so that comes before the first Profile.
    let state = if needs("finish_recovery_import") {
        "unfinished"
    } else if readiness == "setup_required" {
        if lost {
            "lost"
        } else {
            "setup"
        }
    } else if needs("download_complete_recovery_kit") {
        "incomplete"
    } else if needs("download_recovery_kit_with_profile") {
        "profile"
    } else if needs("name_wallet_keys_of_recovery_kit") {
        "unlisted"
    } else if needs("download_recovery_kit_with_wallet_keys") {
        "outdated"
    } else if any {
        "attention"
    } else if saved && is(&status["recovery_download_available"]) {
        "saved"
    } else if saved {
        "again"
    } else if is(&status["protection_configured"]) {
        "verify"
    } else {
        "none"
    };
    // The kits that stay on this computer until somebody takes them away. No
    // list is not an empty one.
    let left = status["local_saved_archives"].as_array().map(|kits| {
        let open = kits.iter().filter(|kit| !is(&kit["encrypted"])).count();
        json!({"kits": kits.len(), "open": open})
    });
    json!({"state": state, "lost": lost, "attention": attention, "records": records,
        "left": left, "keyed": is(&status["protection_configured"])})
}

/// What the kit lacks of the records of somebody who publishes: `missing`,
/// `unknown`, `gone` or `unread`, and how many. Nothing when it lacks none.
fn maker_records(coverage: &Value) -> Value {
    let many = |field: &str| coverage[field].as_u64().unwrap_or(0);
    let (what, many) = match coverage["status"].as_str() {
        Some("outdated") => ("missing", many("missing_count")),
        Some("unknown") if many("finalized_count") > 0 => ("unknown", many("finalized_count")),
        Some("unavailable") if many("unavailable_count") > 0 => ("gone", many("unavailable_count")),
        Some("unavailable") => ("unread", 0),
        _ => return Value::Null,
    };
    json!({"what": what, "many": many})
}

/// The connection of this Home to others in one word: `built_in`, `module` or
/// `none`, or `passkey` when only a sign-in with one shows it. The names are those of the module's maker.
fn connection_now(view: &Value) -> Value {
    use crate::connection_module::OWN_NAME;
    let module = |cid: &Value| {
        let known = list(&view["modules"]).find(|module| module["bundle_cid"] == *cid);
        // A saved Direct line belongs to ElastOS also where this program cannot load it.
        let own = (*cid == crate::connection_module::OWN).then_some(OWN_NAME);
        known.map_or_else(
            || json!({"name": own.unwrap_or_default(), "maker": ""}),
            |module| {
                let maker = text(&module["publisher_did"]);
                let maker = maker.strip_prefix("did:key:").unwrap_or(&maker);
                let short: String = maker.chars().take(16).collect();
                let mut shown = json!({"name": text(&module["name"]), "maker": short});
                let version = text(&module["version"]);
                if !version.is_empty() {
                    let id = text(cid);
                    let suffix: String = id
                        .chars()
                        .skip(id.chars().count().saturating_sub(10))
                        .collect();
                    shown["version"] = json!(version);
                    shown["bundle_suffix"] = json!(suffix);
                }
                shown
            },
        )
    };
    let problem = text(&view["problem"]);
    let now = match (view["in_use"].is_string(), problem.is_empty()) {
        (true, _) => "module",
        (false, true) => "built_in",
        (false, false) => "none",
    };
    json!({"now": now, "module": view["in_use"].is_string().then(|| module(&view["in_use"])),
        "next": view["chosen"].is_string().then(|| module(&view["chosen"])),
        "restart": is(&view["restart_needed"]), "problem": problem,
        "several": is(&view["several"]), "unsupported": text(&view["unsupported"])})
}

fn list_values(object: &Value) -> impl Iterator<Item = &Value> {
    object.as_object().into_iter().flat_map(Map::values)
}

/// Whether Home's keys are behind a passphrase: `set`, `not_set`, `wanted` when
/// a new Home still has to make its first key, or `unknown`.
fn passphrase(lock: Option<&Value>) -> &'static str {
    let Some(lock) = lock else { return "unknown" };
    match lock["kek_backend"].as_str() {
        Some("passphrase-argon2id") => "set",
        Some("legacy-plaintext") => "not_set",
        Some("none") => "wanted",
        _ => "unknown",
    }
}

/// Why an update did not work belongs to its own release. Nothing has gone wrong
/// with another one that is offered, also one of the same version. It is over too
/// when the owner has approved an update after that one.
fn offers_another(update: &Value) -> bool {
    let (ended, approved) = (&update["controller"], &update["last_approved"]);
    let version = text(&ended["new_version"]);
    if !is(&update["available"]) {
        return false;
    }
    if !version.is_empty() && version != text(&update["new_version"]) {
        return true;
    }
    let (ended, last) = (text(&ended["id"]), text(&approved["id"]));
    let release = text(&approved["release_cid"]);
    !ended.is_empty()
        && !last.is_empty()
        && !release.is_empty()
        && (last != ended || release != text(&update["release_cid"]))
}

fn update(update: &Value) -> Value {
    let step = &update["controller"];
    let (mut phase, mut said) = (text(&step["phase"]), text(&step["message"]));
    // After an update that worked, what Home finds when it looks again is news.
    let over = phase == "updated"
        || matches!(phase.as_str(), "restored" | "failed") && offers_another(update);
    if over {
        (phase, said) = (String::new(), String::new());
    }
    let runs = [
        "queued",
        "staging",
        "downloading",
        "verifying",
        "restarting",
    ];
    json!({
        "configured": is(&update["configured"]),
        "available": is(&update["available"]),
        "can_start": is(&update["can_apply"]),
        "is_other": offers_another(update),
        "version": text(&update["new_version"]),
        "publisher": text(&update["publisher"]),
        "changes": texts(&update["changes"]).into_iter().take(32).collect::<Vec<_>>(),
        "message": text(&update["message"]),
        "start_needed": text(&update["start_needed"]),
        "running": runs.contains(&phase.as_str()),
        "phase": phase,
        "said": said,
        "to": text(&step["new_version"]),
        "done": step["completed_bytes"].as_u64(),
        "of": step["total_bytes"].as_u64(),
        "checks": update["background_checks"].is_object()
            .then(|| checks(&update["background_checks"])),
    })
}

fn checks(checks: &Value) -> Value {
    json!({"on": is(&checks["enabled"]), "label": text(&checks["label"]),
        "message": text(&checks["message"])})
}

fn community(membership: &Value) -> Value {
    json!({"configured": is(&membership["configured"]), "joined": is(&membership["joined"]),
        "detail": text(&membership["detail"])})
}

/// `always`, `while_open` or `hidden`. Anything else means that the person has
/// not chosen yet, which is not the same as hidden.
fn presence(presence: &Value) -> Value {
    let mode = match presence["community_presence"].as_str() {
        Some("refused") => "hidden",
        Some(mode @ ("always" | "while_open" | "hidden")) => mode,
        _ => "",
    };
    json!({"configured": is(&presence["configured"]), "joined": is(&presence["joined"]),
        "mode": mode})
}

fn appearance(appearance: &Value) -> Value {
    json!({
        "theme": text(&appearance["theme"]),
        "accent": text(&appearance["accent"]),
        "accent_custom": text(&appearance["accent_custom"]),
        "dock_auto_hide": is(&appearance["dock_auto_hide"]),
        "sounds": is(&appearance["sounds"]),
        "focus_mode": is(&appearance["focus_mode"]),
    })
}

fn background(appearance: &Value) -> Value {
    let strength = appearance["background_overlay_opacity"].as_f64();
    let strength = strength.unwrap_or(0.0).clamp(0.0, 0.8) * 100.0;
    let address = appearance["background_image_url"].as_str();
    let version = address
        .and_then(|address| address.rsplit_once("v="))
        .map(|(_, version)| version);
    json!({
        "picture": address.is_some(),
        // Its name on an app's screen. It is another one for another picture.
        "name": version.map(|version| format!("{BACKGROUND}{version}")),
        "contrast": is(&appearance["background_overlay_enabled"]),
        "strength": strength.round() as u8,
    })
}

fn models(catalog: Option<&Value>, hosted: Option<&Value>, web: Option<&Value>) -> Value {
    let signed = |row: &&Value| row["source"].as_str() == Some("signed-model-catalog");
    let here = catalog.map(|catalog| {
        let rows = list(&catalog["capsules"]).filter(signed).take(MOST_ROWS);
        rows.map(model_here).collect::<Vec<_>>()
    });
    let no_catalog = catalog
        .is_none_or(|catalog| catalog["model_catalog_state"].as_str() == Some("unavailable"));
    let hosted_rows = hosted.map(|status| {
        let live = list(&status["connections"]).filter(|row| is(&row["connected"]));
        live.take(MOST_ROWS)
            .map(|row| {
                json!({"id": text(&row["id"]), "name": text(&row["name"]),
                    "by": text(&row["processor_label"]), "model": text(&row["selected_model"]),
                    "state": hosted_state(row),
                    "answers": row["operation"].as_str() != Some("decision.evaluate")})
            })
            .collect::<Vec<_>>()
    });
    let shared = hosted.map(|status| {
        let rows = list(&status["shared_models"]).take(MOST_ROWS);
        rows.map(|row| {
            json!({"id": text(&row["id"]), "name": text(&row["name"]),
                "people": row["people"].as_u64().unwrap_or(0), "can_stop": is(&row["can_stop"])})
        })
        .collect::<Vec<_>>()
    });
    json!({
        "here": here.filter(|_| !no_catalog),
        "hosted": hosted_rows,
        "unfinished": hosted.map(|status| list(&status["staged_connections"]).count()),
        "shared": shared,
        "shared_unread": hosted.is_some_and(|status| !text(&status["shared_models_error"]).is_empty()),
        "can_change": hosted.is_some_and(|status| is(&status["can_change"])),
        "web": web.map(|policy| json!({"on": is(&policy["enabled"]),
            "every_host": policy["allowed_hosts"].is_null(),
            "hosts": texts(&policy["allowed_hosts"]).into_iter().take(64).collect::<Vec<_>>()})),
    })
}

fn hosted_state(row: &Value) -> &'static str {
    let approval = row["egress_approval_state"].as_str();
    match (approval, row["egress_state"].as_str()) {
        (Some("ended"), _) => "ended",
        (Some("pending"), _) | (_, Some("consent_required")) => "ask",
        (_, Some("paused")) => "paused",
        (_, Some("web_access_required")) => "web",
        _ => "ready",
    }
}

fn model_here(row: &Value) -> Value {
    let runtime = &row["model_runtime"];
    let step = &runtime["preparation"];
    let phase = step["state"].as_str().unwrap_or_default();
    let waits = ["capacity_pending", "reserved", "preparing", "verifying"];
    let state = if is(&runtime["dispatch_ready"]) {
        "ready"
    } else if is(&runtime["admitted"]) {
        if is(&step["activation_pending"]) && step["failure_class"].is_null() {
            "finishing"
        } else {
            "stopped"
        }
    } else if waits.contains(&phase) || phase == "admission_pending" || phase == "uncertain" {
        "getting"
    } else if phase == "failed" {
        "failed"
    } else {
        "not_here"
    };
    let ends = is(&step["cancel_requested"]) && state == "getting";
    let why = [
        &step["failure_class"],
        &runtime["dispatch_unavailable_reason"],
        &row["model_start_blocked_by"],
    ];
    let why = why.into_iter().map(text).find(|why| !why.is_empty());
    // Its name in Assistant, once it can answer there.
    let id = text(&runtime["offer_id"]);
    json!({"id": id, "cid": text(&row["cid"]), "name": text(&row["title"]), "size": row["content_size_bytes"].as_u64(),
        "state": if ends { "ending" } else { state }, "done": step["completed_bytes"].as_u64(),
        "of": step["total_bytes"].as_u64(), "why": why, "memory": text(&row["model_memory_fit"]),
        "waits": phase == "capacity_pending", "kept": is(&runtime["kept"])})
}

/// `state` is `missing` when this Home cannot have agents, `off` until the
/// owner allows them, and `on`. It is `passkey` for an owner who signed in with
/// a wallet: Home shows agents only to a sign-in with the passkey.
fn agents_answer(agents: Answered, apps: Option<&Value>) -> Value {
    let (state, rows) = match &agents {
        // An agent that its owner removed stays in Home's records.
        Ok(answer) => {
            let there = |row: &&Value| !row["retired_at"].is_u64();
            let rows = list(&answer["agents"]).filter(there);
            ("on", rows.take(MOST_ROWS).collect())
        }
        Err(refused) if refused.text.contains("are not built into this Runtime") => {
            ("missing", Vec::new())
        }
        Err(refused) if refused.text.contains("are not turned on for this Home") => {
            ("off", Vec::new())
        }
        Err(refused)
            if refused
                .text
                .contains(super::gateway_agents::WALLET_SESSION_AGENT_REFUSAL) =>
        {
            ("passkey", Vec::new())
        }
        Err(refused) if refused.status == StatusCode::FORBIDDEN => ("missing", Vec::new()),
        Err(_) => ("unavailable", Vec::new()),
    };
    let rows: Vec<_> = rows
        .into_iter()
        .map(|row| {
            json!({"id": text(&row["agent_id"]), "name": text(&row["display_name"]),
                "on": row["active"].as_bool(), "running": is(&row["running"]),
                "stopping": is(&row["stopping"]),
                "plan": text(&row["plan"]["text"]), "goes_on": is(&row["plan"]["open"])})
        })
        .collect();
    let apps = apps.map(|answer| {
        let named = |app: &Value| match app {
            Value::String(name) => name.trim().to_string(),
            app => text(&app["name"]),
        };
        let names = list(&answer["apps"])
            .map(named)
            .filter(|name| !name.is_empty());
        names.take(MOST_ROWS).collect::<Vec<_>>()
    });
    json!({"state": state, "agents": rows, "apps": apps})
}

/// Kinds of chain that say how far they are.
const TELLS: &[&str] = &[
    "evm_json_rpc",
    "mainchain_rest",
    "bitcoin_core_rpc",
    "bitcoin_rest",
];

/// Where a chain can run, in the words of its service.
const PLACES: &[&str] = &[
    "managed_local",
    "external_loopback",
    "remote_backend",
    "not_configured",
];

fn chains(data: &Value) -> Value {
    let rows = list(&data["networks"]).take(MOST_ROWS).map(|row| {
        let id = text(&row["id"]);
        let name = Some(text(&row["display_name"])).filter(|name| !name.is_empty());
        json!({"name": name.unwrap_or_else(|| id.clone()), "id": id,
            "symbol": text(&row["native_symbol"]),
            "tells": row["kind"].as_str().is_some_and(|kind| TELLS.contains(&kind))})
    });
    json!({"chains": rows.collect::<Vec<_>>()})
}

fn chain_state(id: &str, status: Option<&Value>, control: Option<&Value>) -> Value {
    let block = status.and_then(|status| {
        let number = |value: &Value| {
            value.as_u64().or_else(|| {
                let text = value.as_str()?;
                match text.strip_prefix("0x") {
                    Some(hex) => u64::from_str_radix(hex, 16).ok(),
                    None => text.parse().ok(),
                }
            })
        };
        ["block_height", "block_number", "block_number_hex"]
            .iter()
            .find_map(|field| number(&status[*field]))
    });
    let place = control.map(|control| {
        let place = control["state"].as_str();
        let known = place.filter(|place| PLACES.contains(place));
        known.unwrap_or("unavailable")
    });
    json!({"id": id, "online": status.is_some(), "block": block, "place": place,
        "can_control": control.is_some_and(|control| is(&control["control_available"]))})
}

fn part_name(row: &Value) -> String {
    let name = text(&row["name"]);
    let short = ["-provider", "-adapter"]
        .iter()
        .find_map(|end| name.strip_suffix(end));
    short.unwrap_or(&name).to_string()
}

fn part_row(row: &Value) -> Option<Value> {
    let id = text(&row["id"]);
    (!id.is_empty()).then(|| {
        json!({"id": id, "name": part_name(row), "state": text(&row["state"]),
            "service": row["kind"].as_str() == Some("provider")})
    })
}

fn parts(data: &Value, from: usize, max: usize, find: &str) -> Value {
    let find = find.trim().to_lowercase();
    let mut rows: Vec<_> = list(&data["capsules"]).filter_map(part_row).collect();
    rows.retain(|row| {
        find.is_empty()
            || text(&row["name"]).to_lowercase().contains(&find)
            || text(&row["id"]).to_lowercase().contains(&find)
    });
    // Apps first, then services, each by name.
    rows.sort_by_cached_key(|row| (is(&row["service"]), text(&row["name"]), text(&row["id"])));
    let total = rows.len();
    let rows: Vec<_> = rows
        .into_iter()
        .skip(from)
        .take(max.min(MOST_ROWS))
        .collect();
    json!({"total": total, "from": from, "parts": rows})
}

fn allows(rows: &Value) -> Vec<Value> {
    list(rows)
        .map(|row| json!({"name": text(&row["resource"]), "actions": texts(&row["actions"])}))
        .filter(|row| !text(&row["name"]).is_empty())
        .take(MOST_ROWS)
        .collect()
}

fn part_detail(part: &Value, all: &Value) -> Value {
    let manifest = &part["manifest"];
    let trust = &part["trust_evidence"];
    let known = |fields: [&Value; 3]| {
        let found = fields.into_iter().map(text).find(|one| !one.is_empty());
        found.unwrap_or_default()
    };
    // Only a service that runs has operations to ask for.
    let scheme = part_scheme(part);
    let runs = list(&all["capsules"]).any(|row| {
        row["kind"].as_str() == Some("provider")
            && row["state"].as_str() == Some("running")
            && text(&row["id"]).strip_prefix("provider:") == Some(scheme.as_str())
    });
    let mut operations: Vec<_> = list(&part["authority"]["capabilities"])
        .flat_map(|capability| texts(&capability["operations"]))
        .collect();
    operations.sort();
    operations.dedup();
    if manifest["role"].as_str() != Some("provider") || !runs {
        operations.clear();
    }
    operations.truncate(MOST_ROWS);
    let provenance = &part["provenance"];
    json!({
        "id": text(&part["id"]),
        "name": part_name(part),
        "service": part["kind"].as_str() == Some("provider"),
        "state": text(&part["state"]),
        "type": text(&part["type"]),
        "role": text(&manifest["role"]),
        "version": text(&manifest["version"]),
        "maker": known([&provenance["author"], &manifest["author"], &Value::Null]),
        "needs": texts(&part["required_capabilities"]),
        "allows": allows(&part["authority"]["capabilities"]),
        "keeps": texts(&part["storage_namespaces"]),
        "checked": trust.get("verified").map(is),
        "checked_by": text(&trust["verified_by"]),
        "content": known([&provenance["cid"], &part["cid"], &trust["cid"]]),
        "signature": known([&provenance["signature_fingerprint"],
            &trust["signature_fingerprint"], &Value::Null]),
        "operations": operations,
    })
}

fn part_scheme(part: &Value) -> String {
    let provides = text(&part["manifest"]["provides"]);
    let named = ["elastos://", "localhost://"]
        .iter()
        .find_map(|start| provides.strip_prefix(start))
        .and_then(|rest| rest.split('/').next())
        .filter(|scheme| !scheme.is_empty());
    named.map_or_else(|| part_name(part), str::to_string)
}

/// A preview that only shows: it may not run anything or change anything.
fn only_shows(plan: &Value) -> bool {
    plan["schema"].as_str() == Some("elastos.inspect.gate-preview/v1")
        && plan["dispatch"].as_bool() == Some(false)
        && plan["execution"]["mode"].as_str() == Some("preview_only")
        && plan["execution"]["can_dispatch"].as_bool() == Some(false)
        && plan["execution"]["can_mutate"].as_bool() == Some(false)
}

fn plan_detail(plan: &Value) -> Answered {
    if !only_shows(plan) {
        let why = "the preview of an operation could do more than show";
        return Err(Refused::new(StatusCode::BAD_GATEWAY, why));
    }
    Ok(json!({"allows": allows(&plan["capabilities"]), "log": texts(&plan["audit_events"])}))
}

/// The request is in Inbox only when Home's answer names exactly this service,
/// this operation, its resources and the empty request that was sent, and the
/// preview in it cannot run.
fn approval_is_asked(asked: &Value, id: &str, operation: &str) -> Answered {
    let binding = &asked["request_binding"];
    let request = text(&asked["request_id"]);
    let planned: std::collections::BTreeSet<_> = list(&asked["plan"]["capabilities"])
        .map(|capability| text(&capability["resource"]))
        .filter(|resource| !resource.is_empty())
        .collect();
    let mut bound = texts(&binding["resources"]);
    bound.sort();
    let same = asked["status"].as_str() == Some("pending")
        && !request.is_empty()
        && asked["id"].as_str() == Some(id)
        && asked["operation"].as_str() == Some(operation)
        && only_shows(&asked["plan"])
        && binding["schema"].as_str() == Some("elastos.esp.request-binding/v1")
        && binding["request_id"].as_str() == Some(request.as_str())
        && binding["capsule"].as_str() == Some(id)
        && binding["interface"].is_null()
        && binding["method"].as_str() == Some(operation)
        && binding["resources"].is_array()
        && bound.iter().eq(planned.iter())
        && !text(&binding["principal"]).is_empty()
        && !text(&binding["sha256"]).is_empty()
        && binding["bytes"].as_u64() == Some(2)
        && binding["truncated"].as_bool() == Some(false)
        && binding["preview"] == json!({});
    if same {
        return Ok(json!({"asked": true}));
    }
    let why = "the request for an approval did not name what was asked";
    Err(Refused::new(StatusCode::BAD_GATEWAY, why))
}

#[cfg(test)]
#[path = "gateway_system_app/tests.rs"]
mod tests;
