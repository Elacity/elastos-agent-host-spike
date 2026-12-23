use axum::{extract::State, Extension, Json};
use elastos_runtime::capability::{evaluator::ShellPassthroughVerifier, *};
use elastos_runtime::session::{Session, SessionId};
use elastos_server::api::handlers::capability::*;
use serde_json::{json, to_value};
use std::sync::Arc;

#[tokio::test]
async fn pending_and_once_grant_keep_the_requesting_identity() {
    let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let store = Arc::new(CapabilityStore::new());
    let manager = CapabilityManager::new(store.clone(), audit.clone(), Default::default());
    let pending = PendingRequestStore::new(audit.clone());
    let policy = PolicyEvaluator::new(Box::new(ShellPassthroughVerifier), audit);
    let did = "did:key:person";
    let uri = ResourceId::new("localhost://Local/SharedByLocalUsersAndBots/Home/a.txt");
    let id = SessionId::from_string("guest");
    let who = Some(did.into());
    let ask = pending.create_request_with_context(id, who, uri.clone(), Action::Read, "🌿".into());
    let input = json!({"request_id": ask.await.id.as_str(), "duration": "once"});
    let state = CapabilityState {
        pending_store: Arc::new(pending),
        capability_manager: Arc::new(manager),
        capability_store: store,
        policy_evaluator: Arc::new(policy),
        host_state: None,
        v2_guests: None,
    };
    let shell = || Extension(Session::new_shell("shell".into()));
    let rows = list_pending(State(state.clone()), shell(), None).await.0;
    assert_eq!(to_value(rows).unwrap()["requests"][0]["principal_did"], did);
    let input = Json(serde_json::from_value(input).unwrap());
    let reply = grant_request(State(state.clone()), shell(), input).await;
    // The shell gets the grant's id too. Only the Runtime reads what it says.
    let id = reply.unwrap().0.token.unwrap();
    assert!(CapabilityToken::from_base64(&id).is_err());
    let token = state.pending_store.list_requests().await[0]
        .granted_token()
        .cloned()
        .unwrap();
    assert_eq!(token.principal_did(), Some(did));
    let scope = Some("all_sessions_live".into());
    let query = axum::extract::Query(ListCapabilitiesQuery { scope });
    let live = list_capabilities(State(state.clone()), shell(), query);
    let rows = to_value(live.await.unwrap().0).unwrap();
    assert_eq!(rows["capabilities"][0]["principal_did"], did);
    // The asking session's own list does not say whose grant it is.
    let mut asking = Session::new_capsule("guest".into());
    asking.id = SessionId::from_string("guest");
    let query = axum::extract::Query(ListCapabilitiesQuery { scope: None });
    let own = list_capabilities(State(state.clone()), Extension(asking), query);
    let own = to_value(own.await.unwrap().0).unwrap();
    assert_eq!(own["capabilities"].as_array().unwrap().len(), 1);
    assert!(!own.to_string().contains(did), "{own}");
    let mgr = &state.capability_manager;
    let spend = |who| mgr.validate_for_principal(&token, "guest", who, Action::Read, &uri, None);
    for other in [None, Some("did:key:other")] {
        assert!(matches!(
            spend(other).await,
            Err(manager::ValidationError::WrongPrincipalDid { .. })
        ));
    }
    spend(Some(did)).await.unwrap();
    assert!(spend(Some(did)).await.is_err());
}
