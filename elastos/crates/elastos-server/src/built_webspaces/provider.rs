//! Where the requests of Library and of apps come in. A name that people built
//! is answered here, and every other name by Home's own WebSpaces as before.

use std::sync::Arc;

use elastos_common::localhost::{parse_localhost_path, parse_localhost_uri};
use elastos_runtime::provider::{
    dispatch::DispatchFence, Provider, ProviderError, ResourceRequest, ResourceResponse,
};
use serde_json::{json, Value};

use super::host::Host;
use super::space::Space;
use super::{asking, refused, AppCall};

/// A question that only a name that people built has an answer to.
pub(super) const ONLY_BUILT: &str = "only_built_webspace";
/// One answer goes through the door to the apps' Runtime in one piece.
#[cfg(unix)]
pub(super) const MOST_FOR_AN_APP: usize = 240 * 1024;
const NOT_BUILT: &str = "not_built";
pub(super) const ROOT: &str = "localhost://WebSpaces";

pub(super) fn not_built() -> Value {
    json!({"status": "error", "code": NOT_BUILT, "message": "nobody built this WebSpace"})
}

/// What an app's read of any other WebSpace has always been told.
pub(super) fn not_offered() -> Value {
    json!({"status": "error", "code": "root_not_offered", "message": say!("server.webspaces_is_not_offered")})
}

pub(super) fn is_a_bounded_read(request: &Value) -> bool {
    request["op"] == "read" && request["check_revision"] == true
}

/// The part of an address after `localhost://WebSpaces/`, or the whole of
/// `name://…` with the `://` read as `/`. `None` for anything else.
pub(super) fn below_webspaces(path: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    if let Some(("WebSpaces", rest)) =
        parse_localhost_uri(path).or_else(|| parse_localhost_path(path))
    {
        return Some(rest.to_string());
    }
    let (name, rest) = path.split_once("://").unwrap_or((path, ""));
    let is_other = matches!(name, "localhost" | "elastos" | "https") || !path.contains("://");
    (!is_other).then(|| format!("{name}/{rest}"))
}

/// Whether Home's own WebSpaces have this name. Such a name stays theirs.
pub(super) async fn is_a_name_of(own: Option<&Arc<dyn Provider>>, name: &str) -> bool {
    let Some(own) = own else { return false };
    let ask = json!({"op": "list", "path": ROOT, "token": ""});
    let Ok(answer) = own.send_raw(&ask).await else {
        return false;
    };
    let names = answer["data"].as_array().cloned().unwrap_or_default();
    names.iter().any(|entry| {
        let own = entry["name"].as_str().unwrap_or_default();
        own.eq_ignore_ascii_case(name)
    })
}

/// Home's own provider for `localhost://WebSpaces` with the guests before it.
pub(super) struct InHome(pub Arc<Host>);

impl InHome {
    fn guest(&self, request: &Value) -> Option<(Arc<Space>, String)> {
        let below = below_webspaces(request["path"].as_str()?)?;
        let (name, text) = below.split_once('/').unwrap_or((&below, ""));
        Some((self.0.guest(name)?, text.trim_matches('/').to_string()))
    }

    async fn answer(&self, space: Arc<Space>, text: String, request: &Value) -> Value {
        let Ok(turn) = space.turns.clone().try_acquire_owned() else {
            return refused(
                "unavailable",
                say!("server.this_webspace_is_busy_try_again_in_a_moment"),
            );
        };
        let op = request["op"].as_str().unwrap_or_default().to_string();
        let (body, person) = (request.clone(), asking().map(|asking| asking.person));
        // The program of a guest and the disk may take a moment.
        let answer = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            space.answer(person.as_deref(), &op, &text, &body)
        });
        answer.await.unwrap_or_else(|_| {
            refused(
                "unavailable",
                say!("server.this_webspace_stopped_while_it_answered"),
            )
        })
    }

    /// Home's own list, and the guests that this person has a key for.
    async fn with_guests(&self, own: Result<Value, ProviderError>) -> Result<Value, ProviderError> {
        let mut answer = match own {
            Ok(answer) if answer["status"] == "ok" => answer,
            Ok(answer) if self.0.own.is_some() => return Ok(answer),
            Err(error) if self.0.own.is_some() => return Err(error),
            _ => json!({"status": "ok", "data": []}),
        };
        let Some(person) = asking().map(|asking| asking.person) else {
            return Ok(answer);
        };
        let guests = self.0.all();
        let open = tokio::task::spawn_blocking(move || {
            let open = guests.iter().filter_map(|space| space.card(&person));
            open.collect::<Vec<_>>()
        });
        if let Some(entries) = answer["data"].as_array_mut() {
            entries.extend(open.await.unwrap_or_default());
        }
        Ok(answer)
    }

    async fn own(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        match &self.0.own {
            Some(own) => own.send_raw_fenced(request, fence).await,
            None => Err(ProviderError::NoProvider("webspace".into())),
        }
    }
}

#[async_trait::async_trait]
impl Provider for InHome {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        // This way names no person, so it never reaches what people built.
        match &self.0.own {
            Some(own) => own.handle(request).await,
            None => Err(ProviderError::NoProvider("webspace".into())),
        }
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }

    fn name(&self) -> &'static str {
        self.0
            .own
            .as_ref()
            .map_or("built-webspaces", |own| own.name())
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        match &self.0.own {
            Some(own) => own.shutdown().await,
            None => Ok(()),
        }
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, DispatchFence::current())
            .await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        if request["op"] == ONLY_BUILT {
            let Ok(call) = serde_json::from_value::<AppCall>(request["call"].clone()) else {
                return Ok(not_built());
            };
            let mut request = Value::Object(call.body);
            request["op"] = call.op.into();
            request["path"] = call.path.into();
            return Ok(match self.guest(&request) {
                Some((space, text)) => self.answer(space, text, &request).await,
                None => not_built(),
            });
        }
        if let Some((space, text)) = self.guest(request) {
            let _guard = match fence {
                Some(fence) => Some(fence.enter().await.map_err(ProviderError::Provider)?),
                None => None,
            };
            return Ok(self.answer(space, text, request).await);
        }
        if is_a_bounded_read(request) {
            return Ok(not_offered());
        }
        let own = self.own(request, fence).await;
        let path = request["path"]
            .as_str()
            .map(|path| path.trim_end_matches('/'));
        if request["op"] == "list" && path == Some(ROOT) {
            return self.with_guests(own).await;
        }
        own
    }
}

/// The same in the Runtime of the apps. It has no guests: it asks Home, for the
/// app that is running, and Home knows the person and what they allowed it.
#[cfg(unix)]
pub(super) struct AskHome(pub Option<Arc<dyn Provider>>);

#[cfg(unix)]
impl AskHome {
    async fn home(&self, request: &Value) -> Option<Value> {
        use crate::api::home_door::{ask_home, HomeCall};
        let launch = asking()?.launch?;
        let mut body = request.as_object()?.clone();
        let call = AppCall {
            op: body.remove("op")?.as_str()?.to_string(),
            path: body.remove("path")?.as_str()?.to_string(),
            body,
        };
        call.right()?;
        let below = below_webspaces(&call.path)?;
        let name = below.split('/').next().unwrap_or_default();
        if is_a_name_of(self.0.as_ref(), name).await {
            return None;
        }
        if serde_json::to_vec(&call).ok()?.len() > MOST_FOR_AN_APP {
            return Some(refused(
                "invalid",
                say!("server.this_is_too_large_for_an_app_put_it_in_with"),
            ));
        }
        let answer = ask_home(&launch, HomeCall::Space(call), || false).await;
        (answer["code"] != NOT_BUILT).then_some(answer)
    }
}

#[cfg(unix)]
#[async_trait::async_trait]
impl Provider for AskHome {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        match &self.0 {
            Some(own) => own.handle(request).await,
            None => Err(ProviderError::NoProvider("webspace".into())),
        }
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }

    fn name(&self) -> &'static str {
        self.0.as_ref().map_or("built-webspaces", |own| own.name())
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        match &self.0 {
            Some(own) => own.shutdown().await,
            None => Ok(()),
        }
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, DispatchFence::current())
            .await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        if let Some(answer) = self.home(request).await {
            return Ok(answer);
        }
        if is_a_bounded_read(request) {
            return Ok(not_offered());
        }
        match &self.0 {
            Some(own) => own.send_raw_fenced(request, fence).await,
            None => Err(ProviderError::NoProvider("webspace".into())),
        }
    }
}
