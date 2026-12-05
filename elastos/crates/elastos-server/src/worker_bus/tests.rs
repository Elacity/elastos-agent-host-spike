use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capability::{
    pending::GrantDuration, Action, CapabilityManager, CapabilityStore, ResourceId,
    TokenConstraints,
};
use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
use elastos_runtime::session::SessionId;

#[cfg(unix)]
use super::calls::{
    arm_park_panic, arm_pause, call_is_cancelled, cancel_call, end_activation, pause_arrived,
    release_pause, request_stop, start_call, ParkPause,
};
use super::codec::{
    decode_with, CodecError, FrameDecoder, Message, Op, PipeBudget, Session, ACTIVATION_QUEUE,
    CODE_CAP, CONTROL_RESERVE, HOME_QUEUE, MAX_CHUNK_FRAME, MAX_ENCODED_FRAME, REPLY_CAP,
};
use super::grants::{CompleteGrant, EventOutcome, GrantDeny, HomeGrants, WorkerPosture};
#[cfg(unix)]
use super::MAX_CALLS;

fn manager() -> Arc<CapabilityManager> {
    Arc::new(CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        Arc::new(AuditLog::new()),
        Arc::new(MetricsManager::new()),
    ))
}

fn mint(
    manager: &CapabilityManager,
    capsule: &str,
    uses: Option<u32>,
) -> elastos_runtime::capability::CapabilityToken {
    manager.grant(
        capsule,
        ResourceId::new("elastos://notes/page"),
        Action::Read,
        TokenConstraints::new(0, false, None, uses),
        None,
    )
}

fn blank(op: Op, activation: &str, generation: u64, seq: u64) -> Message {
    Message {
        op,
        activation: activation.to_string(),
        generation,
        seq,
        call: None,
        index: None,
        total: None,
        chunk: None,
        stream: None,
        credit: None,
        media: None,
        document: None,
        handle: None,
        resource: None,
        action: None,
        code: None,
        error: None,
        end: None,
    }
}

fn request(
    activation: &str,
    token: elastos_runtime::capability::CapabilityToken,
    generation: u64,
) -> CompleteGrant {
    CompleteGrant {
        activation: activation.to_string(),
        session: activation.to_string(),
        actor: "person:owner".to_string(),
        generation,
        token,
        resource: "elastos://notes/page".to_string(),
        action: "read".to_string(),
        cancelled: Arc::new(AtomicBool::new(false)),
        stop: None,
    }
}

fn nest(depth: usize) -> Vec<u8> {
    let mut body = "1".to_string();
    for _ in 0..depth {
        body = format!("{{\"v\":{body}}}");
    }
    body.into_bytes()
}

#[test]
fn oversize_rejected_before_allocation() {
    let mut decoder = FrameDecoder::new();
    let mut allocated = false;
    let header = ((MAX_ENCODED_FRAME as u32) + 1).to_be_bytes();
    let result = decoder.push_with(&header, Instant::now(), |_| {
        allocated = true;
        Vec::new()
    });
    assert!(matches!(result, Err(CodecError::Oversize)));
    assert!(!allocated);
    assert_eq!(decoder.body_capacity(), 0);

    let mut built = 0;
    let mut huge = format!(
        "{{\"v\":1,\"op\":\"load\",\"activation\":\"act\",\"generation\":1,\"seq\":1,\"index\":0,\"total\":1,\"chunk\":\"{}\"}}",
        "A".repeat(MAX_CHUNK_FRAME)
    );
    if huge.len() <= MAX_CHUNK_FRAME {
        huge.push(' ');
    }
    let chunk = decode_with(huge.as_bytes(), |_| built += 1);
    assert!(matches!(chunk, Err(CodecError::Oversize)));
    assert_eq!(built, 0);

    let oversized = vec![b' '; MAX_ENCODED_FRAME + 1];
    let result = decode_with(&oversized, |_| built += 1);
    assert!(matches!(result, Err(CodecError::Oversize)));
    assert_eq!(built, 0);
}

#[test]
fn unknown_fields_and_duplicates_refused() {
    let mut built = 0;
    let base = r#"{"v":1,"op":"stop","activation":"act","generation":1,"seq":1}"#;
    let good = decode_with(base.as_bytes(), |_| built += 1);
    assert!(good.is_ok(), "{good:?}");
    assert_eq!(built, 1);

    let cases = [
        r#"{"v":1,"op":"stop","activation":"act","generation":1,"seq":1,"extra":"no"}"#,
        r#"{"v":1,"op":"stop","op":"stop","activation":"act","generation":1,"seq":1}"#,
        r#"{"v":1,"op":"stop","o\u0070":"stop","activation":"act","generation":1,"seq":1}"#,
        r#"{"v":1,"op":"call","activation":"act","generation":1,"seq":1,"call":1,"resource":"elastos://notes/page","action":"read","count_use":"1"}"#,
        r#"{"v":1,"op":"call","activation":"act","generation":1,"seq":1,"call":1,"resource":"elastos://notes/page","action":"read","use_grant":"1"}"#,
        r#"{"v":1,"op":"stop","activation":"act","generation":1,"seq":1,"chunk":"YQ=="}"#,
    ];
    for case in cases {
        let mut saw = 0;
        let result = decode_with(case.as_bytes(), |_| saw += 1);
        assert!(result.is_err(), "{case} decoded {result:?}");
        assert_eq!(saw, 0, "{case}");
    }
}

#[test]
fn protocol_depth_is_32_scanner_honours_each_cap() {
    // Root is scan depth 1. A number inside N objects is scanned at depth N+1.
    // Protocol allows depth 32, so 31 objects pass and 32 objects fail.
    let protocol_ok = super::codec::closed_json::reject_closed_json(
        &nest(31),
        super::codec::PROTOCOL_DEPTH,
        |key| key == "v",
    );
    assert!(protocol_ok.is_ok(), "{protocol_ok:?}");
    let protocol_deep = super::codec::closed_json::reject_closed_json(
        &nest(32),
        super::codec::PROTOCOL_DEPTH,
        |key| key == "v",
    );
    let protocol_err = protocol_deep.unwrap_err();
    assert!(
        protocol_err.to_string().contains("depth cap 32"),
        "{protocol_err}"
    );
    let mut built = 0;
    let result = decode_with(&nest(32), |_| built += 1);
    assert!(matches!(result, Err(CodecError::Depth(_))));
    assert_eq!(built, 0);
    let shallow_ok = super::codec::closed_json::reject_closed_json(&nest(7), 8, |key| key == "v");
    assert!(shallow_ok.is_ok(), "{shallow_ok:?}");
    let shallow_deep = super::codec::closed_json::reject_closed_json(&nest(8), 8, |key| key == "v");
    let shallow_err = shallow_deep.unwrap_err();
    assert!(
        shallow_err.to_string().contains("depth cap 8"),
        "{shallow_err}"
    );
}

#[test]
fn ids_and_sequence_bound() {
    let mut session = Session::new("act", 1);
    let mut bad_id = blank(Op::Stop, "", 1, 1);
    assert!(matches!(session.bind(&bad_id), Err(CodecError::Activation)));
    bad_id.activation = "a".repeat(129);
    assert!(matches!(session.bind(&bad_id), Err(CodecError::Activation)));
    bad_id.activation = "has space".to_string();
    assert!(matches!(session.bind(&bad_id), Err(CodecError::Activation)));

    let mut generation = blank(Op::Stop, "act", 0, 1);
    assert!(matches!(
        session.bind(&generation),
        Err(CodecError::Generation)
    ));
    generation.generation = 2;
    assert!(matches!(
        session.bind(&generation),
        Err(CodecError::Generation)
    ));

    let mut seq = blank(Op::Stop, "act", 1, 0);
    assert!(matches!(session.bind(&seq), Err(CodecError::Sequence)));
    seq.seq = 2;
    assert!(matches!(session.bind(&seq), Err(CodecError::Sequence)));
    seq.seq = 1;
    session.bind(&seq).unwrap();
    assert!(matches!(session.bind(&seq), Err(CodecError::Sequence)));

    let mut other = Session::new("other", 1);
    other.bind(&blank(Op::Stop, "other", 1, 1)).unwrap();

    let mut call = blank(Op::Call, "act", 1, 2);
    call.call = Some(0);
    assert!(matches!(
        session.bind(&call),
        Err(CodecError::Field("call"))
    ));

    let mut load = blank(Op::Load, "act", 1, 2);
    load.index = Some(0);
    load.total = Some((CODE_CAP as u64) + 1);
    load.chunk = Some(vec![1]);
    assert!(matches!(session.bind(&load), Err(CodecError::Total)));

    let mut allocated = false;
    let mut reply = Session::new("reply", 1);
    let mut begin = blank(Op::ReplyBegin, "reply", 1, 1);
    begin.call = Some(1);
    begin.total = Some((REPLY_CAP as u64) + 1);
    let over = reply.bind_with(&begin, |_| {
        allocated = true;
        Vec::new()
    });
    assert!(matches!(over, Err(CodecError::Total)));
    assert!(!allocated);

    let mut budget = PipeBudget::default();
    let mut left = HOME_QUEUE - CONTROL_RESERVE;
    let mut name = 0u32;
    while left > 0 {
        let take = left.min(ACTIVATION_QUEUE);
        budget
            .admit(&format!("bulk-{name}"), Op::Run, take)
            .unwrap();
        left -= take;
        name += 1;
    }
    assert!(matches!(
        budget.admit("bulk-more", Op::Run, 1),
        Err(CodecError::Full)
    ));
    budget
        .admit("bulk-more", Op::Stop, CONTROL_RESERVE)
        .unwrap();
    assert!(matches!(
        budget.admit("bulk-more", Op::Stop, 1),
        Err(CodecError::Saturated)
    ));
}

#[tokio::test]
async fn m1_a_revoke_before_install() {
    let grants = Arc::new(HomeGrants::new());
    let runtime = manager();
    let token = mint(&runtime, "cap-a", None);
    let generation = grants.capture("act-a");
    grants.arm_after_mint();
    let pending = {
        let grants = Arc::clone(&grants);
        let runtime = Arc::clone(&runtime);
        let token = token.clone();
        tokio::spawn(async move {
            grants
                .complete(request("act-a", token, generation), &runtime)
                .await
        })
    };
    assert!(grants.wait_after_mint().await);
    let generation_before = grants.generation("act-a");
    grants
        .revoke_token(
            "act-a",
            *token.id(),
            async { Err("unsaved".to_string()) },
            EventOutcome::Sent,
        )
        .await
        .unwrap_err();
    let bumped = grants.generation("act-a");
    assert!(bumped > generation_before);
    grants
        .revoke_token(
            "act-a",
            *token.id(),
            async { Err("unsaved".to_string()) },
            EventOutcome::Sent,
        )
        .await
        .unwrap_err();
    assert_eq!(grants.generation("act-a"), bumped);
    grants.release_after_mint();
    assert!(matches!(pending.await.unwrap(), Err(GrantDeny::Refused)));
    assert_eq!(grants.handle_count("act-a"), 0);
    assert!(!grants.lists("act-a", token.id()));
    assert!(!grants.frame_live("act-a", "person:owner"));
    assert!(grants.tombstoned(token.id()));

    let again = grants.capture("act-a");
    assert!(matches!(
        grants
            .complete(request("act-a", token.clone(), again), &runtime)
            .await,
        Err(GrantDeny::Refused)
    ));
    let threaded = {
        let grants = Arc::clone(&grants);
        let runtime = Arc::clone(&runtime);
        let token = token.clone();
        std::thread::spawn(move || {
            let local = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            local.block_on(async move {
                grants
                    .complete(request("act-a", token, again), &runtime)
                    .await
            })
        })
        .join()
        .unwrap()
    };
    assert!(matches!(threaded, Err(GrantDeny::Refused)));

    let saved = Arc::new(AtomicBool::new(false));
    let aborted_id = TokenId::new();
    grants.capture("act-abort");
    grants.arm_before_save();
    let abort = {
        let grants = Arc::clone(&grants);
        let saved = Arc::clone(&saved);
        tokio::spawn(async move {
            grants
                .revoke_token(
                    "act-abort",
                    aborted_id,
                    async move {
                        saved.store(true, Ordering::Release);
                        Ok(())
                    },
                    EventOutcome::Sent,
                )
                .await
        })
    };
    assert!(grants.wait_before_save().await);
    abort.abort();
    let _ = abort.await;
    assert!(!saved.load(Ordering::Acquire));
    assert!(grants.tombstoned(&aborted_id));

    let failed = HomeGrants::new();
    let token_b = mint(&runtime, "cap-b", None);
    let generation_b = failed.capture("act-b");
    let hidden = failed
        .complete(request("act-b", token_b.clone(), generation_b), &runtime)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&hidden.pipe).contains(&token_b.to_base64().unwrap()));
    let save_err = failed
        .revoke_token(
            "act-b",
            *token_b.id(),
            async { Err("disk".to_string()) },
            EventOutcome::Failed,
        )
        .await;
    assert!(save_err.is_err());
    assert!(failed.tombstoned(token_b.id()));
    assert_eq!(failed.handle_count("act-b"), 0);
    let fresh = failed.capture("act-b");
    assert!(matches!(
        failed
            .complete(request("act-b", token_b.clone(), fresh), &runtime)
            .await,
        Err(GrantDeny::Refused)
    ));

    let saturated = HomeGrants::new();
    let token_c = mint(&runtime, "cap-c", None);
    saturated.capture("act-c");
    saturated
        .revoke_token(
            "act-c",
            *token_c.id(),
            async { Ok(()) },
            EventOutcome::Saturated,
        )
        .await
        .unwrap();
    let later = saturated.capture("act-c");
    assert!(matches!(
        saturated
            .complete(
                request("act-c", mint(&runtime, "cap-c", None), later),
                &runtime
            )
            .await,
        Err(GrantDeny::Closed)
    ));

    generation_only(&runtime).await;
    retire_spent_hold().await;
}

async fn generation_only(runtime: &CapabilityManager) {
    let grants = HomeGrants::new();
    let token = mint(runtime, "cap-gen", None);
    let old = grants.capture("act-gen");
    grants
        .revoke_token(
            "act-gen",
            TokenId::new(),
            async { Ok(()) },
            EventOutcome::Sent,
        )
        .await
        .unwrap();
    assert!(!grants.tombstoned(token.id()));
    assert!(matches!(
        grants
            .complete(request("act-gen", token.clone(), old), runtime)
            .await,
        Err(GrantDeny::Refused)
    ));
    let now = grants.capture("act-gen");
    assert!(now > old);
    grants
        .complete(request("act-gen", token, now), runtime)
        .await
        .unwrap();
}

async fn retire_spent_hold() {
    let _fixture = crate::worker_bus::test_authority_guard().await;
    let runtime = manager();
    let store =
        elastos_runtime::capability::pending::PendingRequestStore::new(Arc::new(AuditLog::new()));
    let spent_session = unique("spent");
    let revoked_session = unique("revoked");
    let spent = mint(&runtime, &spent_session, Some(1));
    let revoked = mint(&runtime, &revoked_session, None);
    let resource = ResourceId::new("elastos://notes/page");
    let book = super::authority();
    let generation = book.capture(&spent_session);
    let hidden = book
        .complete(request(&spent_session, spent.clone(), generation), &runtime)
        .await
        .unwrap();
    runtime
        .validate(&spent, &spent_session, Action::Read, &resource, None)
        .await
        .unwrap();
    assert!(!runtime.can_still_validate(&spent).await);
    book.spend(&spent_session, &hidden.handle);
    assert!(book.lists(&spent_session, spent.id()));
    runtime.revoke(*revoked.id(), "revoked").await.unwrap();
    book.revoke_token(
        &revoked_session,
        *revoked.id(),
        async { Ok(()) },
        EventOutcome::Sent,
    )
    .await
    .unwrap();
    assert!(!book.lists(&revoked_session, revoked.id()));

    let spent_card = store
        .create_request(
            SessionId(spent_session.clone()),
            resource.clone(),
            Action::Read,
        )
        .await;
    store
        .grant_request(spent_card.id.as_str(), spent.clone(), GrantDuration::Once)
        .await
        .unwrap();
    let revoked_card = store
        .create_request(
            SessionId(revoked_session.clone()),
            resource.clone(),
            Action::Read,
        )
        .await;
    store
        .grant_request(
            revoked_card.id.as_str(),
            revoked.clone(),
            GrantDuration::Session,
        )
        .await
        .unwrap();

    let mut stored = 2;
    for session in 0..31 {
        for item in 0..32 {
            let req = store
                .create_request(
                    SessionId(format!("{}-fill-{session}", unique("fill"))),
                    ResourceId::new(format!("elastos://notes/{session}/{item}")),
                    Action::Read,
                )
                .await;
            assert!(req.is_pending(), "{session} {item}");
            stored += 1;
        }
    }
    for item in 0..30 {
        let req = store
            .create_request(
                SessionId(unique("tail")),
                ResourceId::new(format!("elastos://notes/tail/{item}")),
                Action::Read,
            )
            .await;
        assert!(req.is_pending());
        stored += 1;
    }
    assert_eq!(stored, 1024);

    // Age every card before retirement so a second boundary during the fill
    // cannot change which request frees the revoked card's slot.
    let newest = store
        .list_requests()
        .await
        .iter()
        .map(|request| request.requested_at.unix_secs)
        .max()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while elastos_runtime::primitives::time::SecureTimestamp::now().unix_secs <= newest {
        assert!(
            Instant::now() < deadline,
            "wall clock did not pass {newest} within 10 s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let admitted = crate::api::handlers::capability::create_request_retiring(
        &store,
        &runtime,
        None,
        SessionId(unique("later")),
        resource.clone(),
        Action::Read,
        String::new(),
    )
    .await;
    assert!(admitted.is_pending(), "{admitted:?}");
    assert!(store.get_request(revoked_card.id.as_str()).await.is_none());
    let still = store.list_requests().await;
    assert!(still
        .iter()
        .any(|request| { request.session_id.as_str() == spent_session && request.is_granted() }));

    let blocked = crate::api::handlers::capability::create_request_retiring(
        &store,
        &runtime,
        None,
        SessionId(unique("next")),
        resource,
        Action::Read,
        String::new(),
    )
    .await;
    assert!(blocked.is_denied());
    book.remove_activation(&spent_session, generation).await;
}

fn unique(prefix: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}-{}", N.fetch_add(1, Ordering::Relaxed))
}

#[tokio::test]
async fn m1_b_revoke_after_install_holds_the_gate() {
    let grants = Arc::new(HomeGrants::new());
    let runtime = manager();
    let token = mint(&runtime, "cap-b", None);
    let generation = grants.capture("act-b");
    grants.arm_between();
    let pending = {
        let grants = Arc::clone(&grants);
        let runtime = Arc::clone(&runtime);
        let token = token.clone();
        tokio::spawn(async move {
            grants
                .complete(request("act-b", token, generation), &runtime)
                .await
        })
    };
    assert!(grants.wait_between().await);
    let revoke = {
        let grants = Arc::clone(&grants);
        let id = *token.id();
        tokio::spawn(async move {
            grants
                .revoke_token("act-b", id, async { Ok(()) }, EventOutcome::Sent)
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!grants.tombstoned(token.id()));
    assert_eq!(grants.handle_count("act-b"), 0);
    grants.release_between();
    assert!(pending.await.unwrap().is_ok());
    revoke.await.unwrap().unwrap();
    assert_eq!(grants.handle_count("act-b"), 0);
    assert!(!grants.lists("act-b", token.id()));

    let framed = HomeGrants::new();
    let token_f = mint(&runtime, "cap-frame", None);
    let generation_f = framed.capture("act-frame");
    let hidden = framed
        .complete(
            request("act-frame", token_f.clone(), generation_f),
            &runtime,
        )
        .await
        .unwrap();
    assert!(framed.commit_frame("act-frame", generation_f, "person:owner", &hidden.handle));
    assert!(framed.commit_stream("act-frame", generation_f, 7, &hidden.handle));
    assert!(framed.frame_live("act-frame", "person:owner"));
    assert!(framed.stream_live("act-frame", 7));
    framed
        .revoke_token(
            "act-frame",
            *token_f.id(),
            async { Ok(()) },
            EventOutcome::Sent,
        )
        .await
        .unwrap();
    assert_eq!(framed.handle_count("act-frame"), 0);
    assert!(!framed.lists("act-frame", token_f.id()));
    assert!(!framed.frame_live("act-frame", "person:owner"));
    assert!(!framed.stream_live("act-frame", 7));

    let all = HomeGrants::new();
    let token_all = mint(&runtime, "cap-all", None);
    let generation_all = all.capture("act-all");
    all.complete(
        request("act-all", token_all.clone(), generation_all),
        &runtime,
    )
    .await
    .unwrap();
    all.revoke_all("act-all").await;
    assert_eq!(all.handle_count("act-all"), 0);
    assert!(matches!(
        all.complete(
            request("act-all", token_all, all.capture("act-all")),
            &runtime
        )
        .await,
        Err(GrantDeny::Refused)
    ));

    let closed = HomeGrants::new();
    let token_closed = mint(&runtime, "cap-closed", None);
    let generation_closed = closed.capture("act-closed");
    closed
        .complete(
            request("act-closed", token_closed.clone(), generation_closed),
            &runtime,
        )
        .await
        .unwrap();
    closed.close("act-closed").await;
    assert!(matches!(
        closed
            .complete(
                request("act-closed", token_closed, closed.capture("act-closed")),
                &runtime,
            )
            .await,
        Err(GrantDeny::Closed)
    ));
}

#[cfg(unix)]
fn plan_ids(home: &std::path::Path, capsule: &str, session: &str) -> (String, String, String) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let owner = "person:owner";
    let requester = "agent:requester";
    let created = crate::api::gateway::submit_pending_agent_plan(
        home,
        owner,
        requester,
        capsule,
        session,
        &serde_json::json!({
            "steps": [{
                "scheme": "availability",
                "operation": "status",
                "request": {}
            }]
        }),
        now,
    )
    .unwrap();
    let request_id = created["request_id"].as_str().unwrap().to_string();
    let bridge =
        crate::resource_bridge::tests::plan_wait_bridge_for_test(home, requester, capsule, session);
    crate::resource_bridge::retain_agent_plan_dispatch_authority(
        &request_id,
        owner,
        &bridge,
        &created["request"],
    )
    .unwrap();
    (request_id, owner.to_string(), requester.to_string())
}

#[cfg(unix)]
fn park_status(
    home: std::path::PathBuf,
    request_id: String,
    owner: String,
    requester: String,
    capsule: String,
    session: String,
) -> serde_json::Value {
    crate::resource_bridge::tests::park_agent_plan_result_for_test(
        &home,
        &request_id,
        &owner,
        &requester,
        &capsule,
        &session,
    )
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m2_a_cancel_releases_plan_wait() {
    let home = tempfile::tempdir().unwrap();
    let capsule = unique("m2a");
    let session = unique("sess");
    let (request_id, owner, requester) = plan_ids(home.path(), &capsule, &session);
    crate::api::gateway::seams::set_plan_park_ms(home.path(), 60_000);
    let started = Instant::now();

    arm_pause(home.path(), ParkPause::Admit);
    let before_admit = start_call(home.path(), &capsule, 1, 1, false, {
        let home = home.path().to_path_buf();
        let request_id = request_id.clone();
        let owner = owner.clone();
        let requester = requester.clone();
        let capsule = capsule.clone();
        let session = session.clone();
        move || park_status(home, request_id, owner, requester, capsule, session)
    })
    .unwrap();
    while !pause_arrived(home.path(), ParkPause::Admit) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        0
    );
    assert!(cancel_call(home.path(), &capsule, 1, 1));
    release_pause(home.path(), ParkPause::Admit);
    let answer = before_admit.recv(Duration::from_secs(2));
    assert_eq!(answer.unwrap()["code"], "cancelled");
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(before_admit);
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        0
    );
    let reused = start_call(
        home.path(),
        &capsule,
        1,
        1,
        false,
        || serde_json::json!({"type": "heartbeat"}),
    )
    .unwrap();
    assert_eq!(
        reused.recv(Duration::from_secs(2)).unwrap()["type"],
        "heartbeat"
    );
    drop(reused);

    arm_pause(home.path(), ParkPause::BeforePark);
    let before_park = start_call(home.path(), &capsule, 1, 2, false, {
        let home = home.path().to_path_buf();
        let request_id = request_id.clone();
        let owner = owner.clone();
        let requester = requester.clone();
        let capsule = capsule.clone();
        let session = session.clone();
        move || park_status(home, request_id, owner, requester, capsule, session)
    })
    .unwrap();
    while !pause_arrived(home.path(), ParkPause::BeforePark) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        1
    );
    assert!(cancel_call(home.path(), &capsule, 1, 2));
    release_pause(home.path(), ParkPause::BeforePark);
    assert_eq!(
        before_park.recv(Duration::from_secs(2)).unwrap()["code"],
        "cancelled"
    );
    drop(before_park);
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        0
    );

    let parked = start_call(home.path(), &capsule, 1, 3, false, {
        let home = home.path().to_path_buf();
        let request_id = request_id.clone();
        let owner = owner.clone();
        let requester = requester.clone();
        let capsule = capsule.clone();
        let session = session.clone();
        move || park_status(home, request_id, owner, requester, capsule, session)
    })
    .unwrap();
    let sibling = start_call(
        home.path(),
        &capsule,
        1,
        4,
        false,
        || serde_json::json!({"type": "heartbeat"}),
    )
    .unwrap();
    assert_eq!(
        sibling.recv(Duration::from_secs(2)).unwrap()["type"],
        "heartbeat"
    );
    assert!(crate::resource_bridge::wait_for_plan_park(
        home.path(),
        Duration::from_secs(2)
    ));
    let began = Instant::now();
    assert!(cancel_call(home.path(), &capsule, 1, 3));
    assert_eq!(
        parked.recv(Duration::from_secs(2)).unwrap()["code"],
        "cancelled"
    );
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(!call_is_cancelled(home.path(), &capsule, 1, 4));
    drop(parked);
    drop(sibling);
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        0
    );

    let _ = (request_id, owner);
    result_stop_end_timeout_panic(home.path()).await;
    crate::api::gateway::seams::set_plan_park_ms(home.path(), 0);
}

#[cfg(unix)]
async fn result_stop_end_timeout_panic(home: &std::path::Path) {
    let capsule = unique("m2a-result");
    let session = unique("sess");
    let (request_id, owner, requester) = plan_ids(home, &capsule, &session);
    crate::api::gateway::seams::set_plan_park_ms(home, 60_000);
    let parked = start_call(home, &capsule, 1, 8, false, {
        let home = home.to_path_buf();
        let request_id = request_id.clone();
        let owner = owner.clone();
        let requester = requester.clone();
        let capsule = capsule.clone();
        let session = session.clone();
        move || park_status(home, request_id, owner, requester, capsule, session)
    })
    .unwrap();
    assert!(crate::resource_bridge::wait_for_plan_park(
        home,
        Duration::from_secs(2)
    ));
    crate::api::gateway::settle_plan_through_dispatch_for_test(
        home,
        &request_id,
        "completed",
        serde_json::json!({"status": "ok"}),
    )
    .unwrap();
    let settled = parked.recv(Duration::from_secs(2)).unwrap();
    assert_ne!(settled["code"], "cancelled");
    assert_ne!(settled["result"]["status"], "pending");
    drop(parked);
    assert_eq!(crate::resource_bridge::plan_wait_held_for_test(home), 0);

    for (call_id, end, code) in [(9u64, false, "stopped"), (10, true, "ended")] {
        let capsule = unique("m2a-end");
        let session = unique("sess");
        let (request_id, owner, requester) = plan_ids(home, &capsule, &session);
        let parked_capsule = capsule.clone();
        let parked = start_call(home, &capsule, 1, call_id, false, {
            let home = home.to_path_buf();
            move || park_status(home, request_id, owner, requester, parked_capsule, session)
        })
        .unwrap();
        assert!(crate::resource_bridge::wait_for_plan_park(
            home,
            Duration::from_secs(2)
        ));
        if end {
            end_activation(home, &capsule, 1);
        } else {
            request_stop(home, &capsule, 1);
        }
        assert_eq!(parked.recv(Duration::from_secs(2)).unwrap()["code"], code);
        drop(parked);
        assert_eq!(crate::resource_bridge::plan_wait_held_for_test(home), 0);
    }

    crate::api::gateway::seams::set_plan_park_ms(home, 40);
    let capsule = unique("m2a-time");
    let session = unique("sess");
    let (request_id, owner, requester) = plan_ids(home, &capsule, &session);
    let began = Instant::now();
    let parked_capsule = capsule.clone();
    let parked = start_call(home, &capsule, 1, 11, false, {
        let home = home.to_path_buf();
        move || park_status(home, request_id, owner, requester, parked_capsule, session)
    })
    .unwrap();
    let timed = parked.recv(Duration::from_secs(2)).unwrap();
    assert!(began.elapsed() < Duration::from_secs(2));
    assert_eq!(timed["result"]["status"], "pending");
    drop(parked);
    assert_eq!(crate::resource_bridge::plan_wait_held_for_test(home), 0);
    crate::api::gateway::seams::set_plan_park_ms(home, 60_000);

    let capsule = unique("m2a-panic");
    let session = unique("sess");
    let (request_id, owner, requester) = plan_ids(home, &capsule, &session);
    arm_park_panic(home);
    let parked_capsule = capsule.clone();
    let parked = start_call(home, &capsule, 1, 12, false, {
        let home = home.to_path_buf();
        move || park_status(home, request_id, owner, requester, parked_capsule, session)
    })
    .unwrap();
    assert!(parked.recv(Duration::from_secs(2)).is_none());
    for _ in 0..40 {
        if crate::resource_bridge::plan_wait_held_for_test(home) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(crate::resource_bridge::plan_wait_held_for_test(home), 0);
    drop(parked);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m2_b_sixteen_status_calls_isolate_agents() {
    let home = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let capsule_a = unique("agent-a");
    let session_a = unique("sess-a");
    let (request_a, owner_a, requester_a) = plan_ids(home.path(), &capsule_a, &session_a);
    crate::api::gateway::seams::set_plan_park_ms(home.path(), 60_000);
    let mut running = Vec::new();
    for call in 1..=MAX_CALLS as u64 {
        let home_path = home.path().to_path_buf();
        let request_id = request_a.clone();
        let owner = owner_a.clone();
        let requester = requester_a.clone();
        let capsule = capsule_a.clone();
        let session = session_a.clone();
        running.push(
            start_call(home.path(), &capsule_a, 1, call, false, move || {
                park_status(home_path, request_id, owner, requester, capsule, session)
            })
            .unwrap(),
        );
    }
    assert!(crate::resource_bridge::wait_for_plan_park(
        home.path(),
        Duration::from_secs(2)
    ));
    let mut refused = 0;
    let mut waiting = None;
    for (index, call) in running.into_iter().enumerate() {
        if let Some(answer) = call.recv(Duration::from_millis(200)) {
            assert_eq!(answer["code"], "plan_wait_full");
            refused += 1;
            drop(call);
        } else {
            waiting = Some(call);
            let _ = index;
        }
    }
    assert_eq!(refused, 15);
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        1
    );
    let waiting = waiting.expect("one status call stays parked");

    let capsule_b = unique("agent-b");
    let session_b = unique("sess-b");
    let (request_b, owner_b, requester_b) = plan_ids(home.path(), &capsule_b, &session_b);
    let parked_b = capsule_b.clone();
    let agent_b = start_call(home.path(), &capsule_b, 2, 1, false, {
        let home_path = home.path().to_path_buf();
        move || {
            park_status(
                home_path,
                request_b,
                owner_b,
                requester_b,
                parked_b,
                session_b,
            )
        }
    })
    .unwrap();
    let mut held = 0;
    for _ in 0..200 {
        held = crate::resource_bridge::plan_wait_held_for_test(home.path());
        if held == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if held != 2 {
        let answer = agent_b.recv(Duration::from_millis(50));
        panic!("agent B did not take the second permit: held {held}, answer {answer:?}");
    }
    assert!(!cancel_call(home.path(), &capsule_b, 1, 1));
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        2
    );
    assert!(cancel_call(home.path(), &capsule_a, 1, waiting.call_id()));
    assert_eq!(
        waiting.recv(Duration::from_secs(2)).unwrap()["code"],
        "cancelled"
    );
    drop(waiting);
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        1
    );
    assert!(agent_b.recv(Duration::from_millis(200)).is_none());

    let first = crate::resource_bridge::hold_plan_wait_for_test(other.path()).unwrap();
    let second = crate::resource_bridge::hold_plan_wait_for_test(other.path()).unwrap();
    assert!(crate::resource_bridge::plan_waits_block_another_start(
        other.path()
    ));
    drop(first);
    drop(second);
    drop(agent_b);

    let v1_capsule = unique("v1");
    let first_v1 = start_call(
        home.path(),
        &v1_capsule,
        1,
        1,
        true,
        || serde_json::json!({"type": "heartbeat"}),
    )
    .unwrap();
    assert!(start_call(home.path(), &v1_capsule, 1, 2, true, || {
        serde_json::json!({"type": "heartbeat"})
    })
    .is_err());
    assert_eq!(
        crate::resource_bridge::plan_wait_held_for_test(home.path()),
        0
    );
    drop(first_v1);
    crate::api::gateway::seams::set_plan_park_ms(home.path(), 0);
}

#[test]
fn r2_m4_coalesced_frames_preserve_remainder() {
    let bytes = [0, 0, 0, 2, b'a', b'b', 0, 0, 0, 1, b'c'];
    let mut decoder = FrameDecoder::new();
    let now = Instant::now();
    let (first, used) = decoder.push(&bytes, now).unwrap();
    assert_eq!(first.unwrap(), b"ab");
    assert_eq!(used, 6);
    let (second, used) = decoder.push(&bytes[used..], now).unwrap();
    assert_eq!(second.unwrap(), b"c");
    assert_eq!(used, 5);
    for split in 1..bytes.len() {
        let mut decoder = FrameDecoder::new();
        let mut output = Vec::new();
        for mut chunk in [&bytes[..split], &bytes[split..]] {
            while !chunk.is_empty() {
                let (body, used) = decoder.push(chunk, now).unwrap();
                assert!(used > 0);
                chunk = &chunk[used..];
                if let Some(body) = body {
                    output.push(body);
                }
            }
        }
        assert_eq!(output, [b"ab".to_vec(), b"c".to_vec()]);
    }
}

#[test]
fn r2_m3_pipe_budget_releases_and_bounds_keys() {
    let mut budget = PipeBudget::default();
    for _ in 0..32 {
        budget.admit("a", Op::Call, ACTIVATION_QUEUE).unwrap();
        budget.release("a", ACTIVATION_QUEUE);
    }
    budget.admit("a", Op::Call, ACTIVATION_QUEUE).unwrap();
    budget.remove_activation("a");
    budget.admit("a", Op::Call, ACTIVATION_QUEUE).unwrap();
    budget.remove_activation("a");
    for i in 0..256 {
        budget.admit(&i.to_string(), Op::Call, 1).unwrap();
    }
    assert_eq!(budget.admit("overflow", Op::Call, 1), Err(CodecError::Full));
    budget.remove_activation("0");
    budget.admit("overflow", Op::Call, 1).unwrap();
}

#[tokio::test]
async fn r6_removed_worker_capture_cannot_install_grants() {
    let grants = HomeGrants::new();
    let runtime = manager();
    grants.bind_worker("removed").await.unwrap();
    let old = grants.capture("removed");
    grants.remove_activation("removed", old).await;
    assert_eq!(grants.book_count_for_test(), 0);
    assert_eq!(grants.ended_count_for_test(), 1);

    let captured = grants.capture("removed");
    let result = grants
        .complete(
            request("removed", mint(&runtime, "removed", None), captured),
            &runtime,
        )
        .await;
    assert!(matches!(result, Err(GrantDeny::Closed)));
    assert_eq!(captured, 0);
    assert_eq!(grants.book_count_for_test(), 0);
    assert_eq!(grants.handle_count("removed"), 0);
    assert_eq!(grants.worker_posture("removed"), WorkerPosture::Ended);
    assert_eq!(grants.bind_worker("removed").await, Err(GrantDeny::Closed));
}

#[tokio::test]
async fn r6_closed_book_capture_refuses_while_book_is_retained() {
    let grants = HomeGrants::new();
    let runtime = manager();
    grants.bind_worker("closed").await.unwrap();
    let old = grants.capture("closed");
    grants.close("closed").await;
    assert_eq!(grants.book_count_for_test(), 1);
    assert_eq!(grants.ended_count_for_test(), 0);
    assert_eq!(grants.capture("closed"), 0);
    for generation in [0, old] {
        assert!(matches!(
            grants
                .complete(
                    request("closed", mint(&runtime, "closed", None), generation),
                    &runtime
                )
                .await,
            Err(GrantDeny::Closed)
        ));
    }
    assert_eq!(grants.handle_count("closed"), 0);
    assert_eq!(grants.worker_posture("closed"), WorkerPosture::Ended);
}

#[tokio::test]
async fn r6_complete_requires_a_current_live_generation() {
    let grants = HomeGrants::new();
    let runtime = manager();
    let captured = grants.capture("live");
    assert!(captured > 0);
    for (activation, generation) in [("missing", captured), ("live", 0), ("live", captured + 1)] {
        assert!(matches!(
            grants
                .complete(
                    request(activation, mint(&runtime, activation, None), generation),
                    &runtime
                )
                .await,
            Err(GrantDeny::Refused)
        ));
    }
    assert_eq!(grants.handle_count("live"), 0);
    grants
        .complete(
            request("live", mint(&runtime, "live", None), captured),
            &runtime,
        )
        .await
        .unwrap();
    assert_eq!(grants.handle_count("live"), 1);
}

#[tokio::test]
async fn r2_m3_grant_books_and_handles_are_bounded_and_released() {
    let grants = HomeGrants::new();
    let runtime = manager();
    for i in 0..super::grants::MAX_BOOKS {
        assert!(grants.capture(&i.to_string()) > 0);
        grants.bind_worker(&i.to_string()).await.unwrap();
    }
    assert_eq!(grants.capture("overflow"), 0);
    assert_eq!(grants.bind_worker("overflow").await, Err(GrantDeny::Full));
    let old = grants.capture("0");
    grants.remove_activation("0", old).await;
    let fresh = grants.capture("fresh");
    assert!(fresh > old);
    assert!(matches!(
        grants
            .complete(request("0", mint(&runtime, "0", None), old), &runtime)
            .await,
        Err(GrantDeny::Closed)
    ));
    for _ in 0..super::grants::MAX_HANDLES {
        grants
            .complete(
                request("fresh", mint(&runtime, "fresh", None), fresh),
                &runtime,
            )
            .await
            .unwrap();
    }
    assert!(matches!(
        grants
            .complete(
                request("fresh", mint(&runtime, "fresh", None), fresh),
                &runtime
            )
            .await,
        Err(GrantDeny::Full)
    ));
    let untouched = HomeGrants::new();
    for i in 0..512 {
        untouched
            .revoke_token(
                &i.to_string(),
                TokenId::new(),
                async { Ok(()) },
                EventOutcome::Sent,
            )
            .await
            .unwrap();
        untouched.revoke_all(&i.to_string()).await;
    }
    assert_eq!(untouched.book_count_for_test(), 0);
}

#[tokio::test]
async fn r2_h1_revoke_all_sweeps_unlisted_and_waiting_grants() {
    let grants = Arc::new(HomeGrants::new());
    let runtime = manager();
    let generation = grants.capture("unlisted-launch");
    let token = mint(&runtime, "unlisted-launch", None);
    let hidden = grants
        .complete(
            request("unlisted-launch", token.clone(), generation),
            &runtime,
        )
        .await
        .unwrap();
    assert!(grants.commit_frame("unlisted-launch", generation, "owner", &hidden.handle));
    assert!(grants.commit_stream("unlisted-launch", generation, 1, &hidden.handle));
    grants.arm_after_mint();
    let pending = {
        let grants = grants.clone();
        let runtime = runtime.clone();
        let token = token.clone();
        tokio::spawn(async move {
            grants
                .complete(request("unlisted-launch", token, generation), &runtime)
                .await
        })
    };
    assert!(grants.wait_after_mint().await);
    runtime.revoke_all("test");
    grants.revoke_all_books(&runtime).await;
    grants.release_after_mint();
    assert!(matches!(pending.await.unwrap(), Err(GrantDeny::Refused)));
    assert!(!grants.lists("unlisted-launch", token.id()));
    assert!(!grants.frame_live("unlisted-launch", "owner"));
    assert!(!grants.stream_live("unlisted-launch", 1));
}

#[tokio::test]
async fn r2_h2_expiry_closes_all_grant_queries() {
    let grants = HomeGrants::new();
    let runtime = manager();
    let generation = grants.capture("expiry");
    let expired = runtime.grant(
        "expiry",
        ResourceId::new("elastos://notes/page"),
        Action::Read,
        TokenConstraints::default(),
        Some(elastos_runtime::primitives::time::SecureTimestamp::at(1)),
    );
    assert!(matches!(
        grants
            .complete(request("expiry", expired, generation), &runtime)
            .await,
        Err(GrantDeny::Refused)
    ));

    let token = mint(&runtime, "expiry", None);
    let hidden = grants
        .complete(request("expiry", token.clone(), generation), &runtime)
        .await
        .unwrap();
    assert!(grants.commit_frame("expiry", generation, "owner", &hidden.handle));
    assert!(grants.commit_stream("expiry", generation, 1, &hidden.handle));
    // Set the stored expiry to the past without a timing-dependent sleep.
    grants.expire_for_test("expiry", &hidden.handle);
    assert!(!grants.lists("expiry", token.id()));
    assert!(!grants.frame_live("expiry", "owner"));
    assert!(!grants.stream_live("expiry", 1));
    assert!(!grants.commit_frame("expiry", generation, "owner", &hidden.handle));
    assert!(!grants.commit_stream("expiry", generation, 2, &hidden.handle));
}

#[tokio::test]
async fn r2_m5_single_revoke_preserves_other_grants_saturation_ends_all() {
    let grants = HomeGrants::new();
    let runtime = manager();
    let generation = grants.capture("two");
    let first = mint(&runtime, "two", None);
    let second = mint(&runtime, "two", None);
    let h1 = grants
        .complete(request("two", first.clone(), generation), &runtime)
        .await
        .unwrap();
    grants
        .complete(request("two", second.clone(), generation), &runtime)
        .await
        .unwrap();
    assert!(grants.commit_frame("two", generation, "owner", &h1.handle));
    assert!(grants.commit_stream("two", generation, 1, &h1.handle));
    grants
        .revoke_token("two", *second.id(), async { Ok(()) }, EventOutcome::Sent)
        .await
        .unwrap();
    assert!(grants.frame_live("two", "owner"));
    assert!(grants.stream_live("two", 1));
    grants
        .revoke_token(
            "two",
            TokenId::new(),
            async { Ok(()) },
            EventOutcome::Saturated,
        )
        .await
        .unwrap();
    assert!(!grants.lists("two", first.id()));
    assert_eq!(grants.handle_count("two"), 0);
    assert!(!grants.frame_live("two", "owner"));
    assert!(!grants.stream_live("two", 1));
}

#[test]
fn r2_m6_signals_before_start_refuse_admission() {
    use super::calls::{end_activation, remove_activation, request_stop, start_call};
    let home = std::env::temp_dir().join(unique("early-signals"));
    end_activation(&home, "ended", 1);
    request_stop(&home, "stopped", 1);
    for (activation, reason) in [("ended", "ended"), ("stopped", "stopped")] {
        let called = Arc::new(AtomicBool::new(false));
        let inside = called.clone();
        let result = start_call(&home, activation, 1, 1, false, move || {
            inside.store(true, Ordering::Release);
            serde_json::Value::Null
        });
        assert_eq!(result.err(), Some(reason));
        assert!(!called.load(Ordering::Acquire));
        remove_activation(&home, activation, 1);
    }
}

#[test]
fn r2_low_bad_load_leaves_state_unchanged() {
    let mut session = Session::new("load", 1);
    let mut message = blank(Op::Load, "load", 1, 1);
    message.index = Some(0);
    message.total = Some(10);
    message.chunk = Some(vec![]);
    assert!(session.bind(&message).is_err());
    message.total = Some(1);
    message.chunk = Some(vec![1]);
    session.bind(&message).unwrap();
    let error = decode_with(br#"{"duplicate key":1}"#, |_| panic!("build"));
    assert!(matches!(error, Err(CodecError::Unknown(_))));
}

#[test]
fn r2_m7_closed_json_is_in_trusted_census() {
    let census: serde_json::Value =
        serde_json::from_str(include_str!("../../../../trusted-code.json")).unwrap();
    assert!(census["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|file| file == "elastos/crates/elastos-server/src/worker_bus/codec/closed_json.rs"));
}

#[test]
fn r2_m8_pause_hooks_have_test_only_boundaries() {
    // This structural check also protects the non-test build. A hook moved
    // outside these boundaries fails here even when no caller uses it.
    assert!(include_str!("grants/mod.rs").contains("#[cfg(test)]\nmod pause;"));
    assert!(include_str!("calls/park.rs").contains("#[cfg(test)]\nmod hooks {"));
    let source = include_str!("../resource_bridge.rs");
    for call in [
        "crate::worker_bus::wait_park_pause(",
        "if crate::worker_bus::take_park_panic(",
    ] {
        for (position, _) in source.match_indices(call) {
            assert!(source[..position].trim_end().ends_with("#[cfg(test)]"));
        }
    }
}

#[test]
fn r2_m7_unix_call_test_imports_have_platform_gate() {
    assert!(include_str!("tests.rs").contains("#[cfg(unix)]\nuse super::calls::{"));
    assert!(include_str!("tests.rs").contains("#[cfg(unix)]\nuse super::MAX_CALLS;"));
}

#[tokio::test]
async fn r2_m5_saturation_clears_every_handle() {
    let grants = HomeGrants::new();
    let runtime = manager();
    let generation = grants.capture("saturated");
    let first = mint(&runtime, "saturated", None);
    let other = mint(&runtime, "saturated", None);
    grants
        .complete(request("saturated", first.clone(), generation), &runtime)
        .await
        .unwrap();
    grants
        .complete(request("saturated", other.clone(), generation), &runtime)
        .await
        .unwrap();
    grants
        .revoke_token(
            "saturated",
            *first.id(),
            async { Ok(()) },
            EventOutcome::Saturated,
        )
        .await
        .unwrap();
    assert!(!grants.lists("saturated", other.id()));
    assert_eq!(grants.handle_count("saturated"), 0);
}

#[tokio::test]
async fn r2_m3_tombstones_stop_at_cap_and_close_grants() {
    let grants = HomeGrants::new();
    let runtime = manager();
    let generation = grants.capture("tomb-cap");
    let token = mint(&runtime, "tomb-cap", None);
    grants
        .complete(request("tomb-cap", token.clone(), generation), &runtime)
        .await
        .unwrap();
    for _ in 0..=super::grants::MAX_TOMBS {
        assert!(grants
            .revoke_token(
                "tomb-cap",
                TokenId::new(),
                async { Err("unsaved".to_string()) },
                EventOutcome::Sent,
            )
            .await
            .is_err());
    }
    assert!(!grants.lists("tomb-cap", token.id()));
    assert!(matches!(
        grants
            .complete(request("tomb-cap", token, generation), &runtime)
            .await,
        Err(GrantDeny::Full)
    ));
}

#[tokio::test]
async fn r2_m5_saturation_ends_grants_before_persistence() {
    let grants = Arc::new(HomeGrants::new());
    let runtime = manager();
    let generation = grants.capture("saturation-save");
    let revoked = mint(&runtime, "saturation-save", None);
    let other = mint(&runtime, "saturation-save", None);
    grants
        .complete(
            request("saturation-save", revoked.clone(), generation),
            &runtime,
        )
        .await
        .unwrap();
    grants
        .complete(
            request("saturation-save", other.clone(), generation),
            &runtime,
        )
        .await
        .unwrap();
    grants.arm_before_save();
    let pending = {
        let grants = grants.clone();
        tokio::spawn(async move {
            grants
                .revoke_token(
                    "saturation-save",
                    *revoked.id(),
                    async { Err("disk".to_string()) },
                    EventOutcome::Saturated,
                )
                .await
        })
    };
    assert!(grants.wait_before_save().await);
    let live_before_save = grants.lists("saturation-save", other.id());
    let count_before_save = grants.handle_count("saturation-save");
    grants.release_before_save();
    assert!(pending.await.unwrap().is_err());
    assert!(!live_before_save);
    assert_eq!(count_before_save, 0);
}

#[tokio::test]
async fn r3_m2_failed_encoding_installs_nothing() {
    let grants = HomeGrants::new();
    let runtime = manager();
    let generation = grants.capture("encode-failure");
    let resource = format!("elastos://notes/{}", "x".repeat(MAX_ENCODED_FRAME + 1));
    let token = runtime.grant(
        "encode-failure",
        ResourceId::new(&resource),
        Action::Read,
        TokenConstraints::default(),
        None,
    );
    let mut req = request("encode-failure", token.clone(), generation);
    req.resource = token.resource().to_string();
    assert!(matches!(
        grants.complete(req, &runtime).await,
        Err(GrantDeny::Refused)
    ));
    assert_eq!(grants.handle_count("encode-failure"), 0);
    assert!(!grants.lists("encode-failure", token.id()));
    let hidden = grants
        .complete(
            request(
                "encode-failure",
                mint(&runtime, "encode-failure", None),
                generation,
            ),
            &runtime,
        )
        .await
        .unwrap();
    let event = super::codec::decode_body(&hidden.pipe[4..]).unwrap();
    assert_eq!(event.seq, 1, "failed publication consumes no sequence");
}

#[tokio::test]
async fn r3_m4_settled_revocations_release_capacity() {
    let grants = HomeGrants::new();
    let runtime = manager();
    grants.bind_worker("settled").await.unwrap();
    for _ in 0..super::grants::MAX_TOMBS + 2 {
        let token = mint(&runtime, "settled", None);
        let generation = grants.capture("settled");
        grants
            .complete(request("settled", token.clone(), generation), &runtime)
            .await
            .unwrap();
        grants
            .revoke_token(
                "settled",
                *token.id(),
                async {
                    runtime
                        .revoke(*token.id(), "test settlement")
                        .await
                        .map_err(|err| err.to_string())
                },
                EventOutcome::Sent,
            )
            .await
            .unwrap();
        assert!(!grants.tombstoned(token.id()));
        assert!(!grants.lists("settled", token.id()));
        assert!(matches!(
            grants
                .complete(
                    request("settled", token, grants.capture("settled")),
                    &runtime
                )
                .await,
            Err(GrantDeny::Refused)
        ));
    }
    grants.bind_worker("next-worker").await.unwrap();
    let generation = grants.capture("next-worker");
    grants
        .complete(
            request(
                "next-worker",
                mint(&runtime, "next-worker", None),
                generation,
            ),
            &runtime,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn r3_low_grant_events_have_per_activation_sequence() {
    let grants = HomeGrants::new();
    let runtime = manager();
    for (activation, seq) in [("seq-a", 1), ("seq-b", 1), ("seq-a", 2)] {
        let generation = grants.capture(activation);
        let hidden = grants
            .complete(
                request(activation, mint(&runtime, activation, None), generation),
                &runtime,
            )
            .await
            .unwrap();
        assert_eq!(
            super::codec::decode_body(&hidden.pipe[4..]).unwrap().seq,
            seq
        );
    }
}

#[test]
fn r3_low_finished_reply_rejects_duplicate_end_and_late_chunk() {
    let mut session = Session::new("reply-end", 1);
    let mut begin = blank(Op::ReplyBegin, "reply-end", 1, 1);
    begin.call = Some(1);
    begin.total = Some(1);
    session.bind(&begin).unwrap();
    let mut chunk = blank(Op::ReplyChunk, "reply-end", 1, 2);
    chunk.call = Some(1);
    chunk.chunk = Some(vec![42]);
    session.bind(&chunk).unwrap();
    let mut end = blank(Op::ReplyEnd, "reply-end", 1, 3);
    end.call = Some(1);
    end.total = Some(1);
    session.bind(&end).unwrap();
    end.seq = 4;
    assert_eq!(session.bind(&end), Err(CodecError::Total));
    chunk.seq = 4;
    chunk.chunk = Some(Vec::new());
    assert_eq!(session.bind(&chunk), Err(CodecError::Total));
    begin.seq = 4;
    session.bind(&begin).unwrap();
    chunk.seq = 5;
    chunk.chunk = Some(vec![43]);
    session.bind(&chunk).unwrap();
    end.seq = 6;
    session.bind(&end).unwrap();
}

#[test]
fn r3_low_chunk_op_limit_applies_before_json_build_without_chunk_field() {
    for op in ["load", "reply-chunk", "stream-chunk"] {
        let body = format!(
            r#"{{"v":1,"op":"{op}","activation":"{}","generation":1,"seq":1}}"#,
            "x".repeat(MAX_CHUNK_FRAME)
        );
        let mut built = false;
        assert_eq!(
            decode_with(body.as_bytes(), |_| built = true),
            Err(CodecError::Oversize)
        );
        assert!(!built);
    }
}

#[test]
fn r3_low_partial_and_bad_length_reset_decoder_before_allocation() {
    let now = Instant::now();
    for prefix in [&[0][..], &[0, 0, 0, 2, 42][..]] {
        let mut decoder = FrameDecoder::new();
        assert!(decoder.push(prefix, now).unwrap().0.is_none());
        assert_eq!(
            decoder.push(
                &[],
                now + super::codec::PARTIAL_DEADLINE + Duration::from_millis(1)
            ),
            Err(CodecError::Partial)
        );
        assert_eq!(
            decoder.push(&[0, 0, 0, 1, 7], now).unwrap().0,
            Some(vec![7])
        );
    }
    let mut decoder = FrameDecoder::new();
    let mut allocated = false;
    assert_eq!(
        decoder.push_with(&[0; 4], now, |_| {
            allocated = true;
            Vec::new()
        }),
        Err(CodecError::BadLength)
    );
    assert!(!allocated);
    assert_eq!(
        decoder.push(&[0, 0, 0, 1, 9], now).unwrap().0,
        Some(vec![9])
    );
}

#[tokio::test]
async fn r3_m4_settled_bulk_revocations_release_capacity() {
    let grants = HomeGrants::new();
    let runtime = manager();
    grants.bind_worker("bulk-settled").await.unwrap();
    for _ in 0..super::grants::MAX_TOMBS + 2 {
        let mut tokens = Vec::new();
        for _ in 0..super::grants::MAX_TOMBS + 1 {
            let token = mint(&runtime, "bulk-settled", None);
            let generation = grants.capture("bulk-settled");
            grants
                .complete(request("bulk-settled", token.clone(), generation), &runtime)
                .await
                .unwrap();
            tokens.push(token);
        }
        runtime.revoke_all("test epoch settlement");
        grants.revoke_all_books(&runtime).await;
        assert_eq!(grants.handle_count("bulk-settled"), 0);
        for token in tokens {
            assert!(!grants.tombstoned(token.id()));
            assert!(!grants.lists("bulk-settled", token.id()));
            assert!(matches!(
                grants
                    .complete(
                        request("bulk-settled", token, grants.capture("bulk-settled")),
                        &runtime
                    )
                    .await,
                Err(GrantDeny::Refused)
            ));
        }
    }
    let generation = grants.capture("bulk-settled");
    grants
        .complete(
            request(
                "bulk-settled",
                mint(&runtime, "bulk-settled", None),
                generation,
            ),
            &runtime,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn r3_m4_settled_revoke_refuses_inflight_approval() {
    let grants = Arc::new(HomeGrants::new());
    let runtime = manager();
    let token = mint(&runtime, "settled-inflight", None);
    let generation = grants.capture("settled-inflight");
    grants.arm_after_mint();
    let pending = {
        let grants = Arc::clone(&grants);
        let runtime = Arc::clone(&runtime);
        let token = token.clone();
        tokio::spawn(async move {
            grants
                .complete(request("settled-inflight", token, generation), &runtime)
                .await
        })
    };
    assert!(grants.wait_after_mint().await);
    grants
        .revoke_token(
            "settled-inflight",
            *token.id(),
            async {
                runtime
                    .revoke(*token.id(), "test persisted revoke")
                    .await
                    .map_err(|error| error.to_string())
            },
            EventOutcome::Sent,
        )
        .await
        .unwrap();
    assert!(!grants.tombstoned(token.id()));
    assert!(!runtime.can_still_validate(&token).await);
    grants.release_after_mint();
    assert!(matches!(pending.await.unwrap(), Err(GrantDeny::Refused)));
    assert_eq!(grants.handle_count("settled-inflight"), 0);
    assert!(!grants.lists("settled-inflight", token.id()));
    assert!(matches!(
        grants
            .complete(
                request(
                    "settled-inflight",
                    token,
                    grants.capture("settled-inflight")
                ),
                &runtime
            )
            .await,
        Err(GrantDeny::Refused)
    ));
}

#[tokio::test]
async fn r4_h1_late_remove_keeps_the_rebound_worker() {
    let grants = Arc::new(HomeGrants::new());
    grants.bind_worker("rebind").await.unwrap();
    let first = grants.generation("rebind");
    grants.bind_worker("rebind").await.unwrap();
    let second = grants.generation("rebind");
    assert!(second > first);
    grants.remove_activation("rebind", first).await;
    assert!(grants.worker_bound("rebind"));
    assert_eq!(grants.generation("rebind"), second);
    assert!(matches!(
        grants.worker_posture("rebind"),
        WorkerPosture::Live(generation) if generation == second
    ));
}

#[tokio::test]
async fn r4_h1_remove_holds_the_gate_against_bind() {
    let grants = Arc::new(HomeGrants::new());
    grants.bind_worker("ending").await.unwrap();
    let generation = grants.generation("ending");
    grants.arm_during_unbind();
    let pending = {
        let grants = Arc::clone(&grants);
        tokio::spawn(async move {
            grants.remove_activation("ending", generation).await;
        })
    };
    assert!(grants.wait_during_unbind().await);
    assert!(!grants.worker_bound("ending"));
    assert_eq!(grants.worker_posture("ending"), WorkerPosture::Ended);
    let waiting = {
        let grants = Arc::clone(&grants);
        tokio::spawn(async move { grants.bind_worker("ending").await })
    };
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!waiting.is_finished());
    grants.release_during_unbind();
    pending.await.unwrap();
    assert_eq!(waiting.await.unwrap(), Err(GrantDeny::Closed));
    assert!(!grants.worker_bound("ending"));
    assert_eq!(grants.worker_posture("ending"), WorkerPosture::Ended);
    assert_eq!(grants.book_count_for_test(), 0);
}

#[tokio::test]
async fn r4_h1_closed_worker_cannot_be_rebound() {
    let grants = HomeGrants::new();
    grants.bind_worker("closing").await.unwrap();
    let generation = grants.generation("closing");
    grants.close("closing").await;
    assert_eq!(grants.bind_worker("closing").await, Err(GrantDeny::Closed));
    assert!(!grants.worker_bound("closing"));
    assert_eq!(grants.worker_posture("closing"), WorkerPosture::Ended);
    assert_eq!(grants.generation("closing"), generation);
}

#[tokio::test]
async fn r4_h1_closed_guest_is_not_a_worker_end() {
    let grants = HomeGrants::new();
    let generation = grants.capture("guest");
    grants.close("guest").await;
    assert_eq!(grants.worker_posture("guest"), WorkerPosture::Open);
    assert!(!grants.worker_bound("guest"));
    assert_eq!(grants.generation("guest"), generation);
}

#[tokio::test]
async fn r4_h1_ended_worker_publish_returns_no_signed_token() {
    let _fixture = super::test_authority_guard().await;
    let runtime = manager();
    let id = unique("ended-token");
    let book = super::authority();
    book.bind_worker(&id).await.unwrap();
    let generation = book.generation(&id);
    book.remove_activation(&id, generation).await;
    let token = mint(&runtime, &id, None);
    let encoded = token.to_base64().unwrap();
    assert!(runtime.can_still_validate(&token).await);
    let line = super::worker_capability_line(&id, &encoded, &runtime, &id, 0, None)
        .await
        .expect("an ended worker does not fall through to the raw token");
    assert_eq!(line["code"], "revoked");
    assert!(line.get("token").is_none());
    assert!(!line.to_string().contains(&encoded));
    assert!(!runtime.can_still_validate(&token).await);

    assert_eq!(book.bind_worker(&id).await, Err(GrantDeny::Closed));
    let next = unique("replacement-token");
    book.bind_worker(&next).await.unwrap();
    let rebound = book.generation(&next);
    assert!(rebound > generation);
    let again = mint(&runtime, &next, None);
    let again_encoded = again.to_base64().unwrap();
    let hidden = super::worker_capability_line(&next, &again_encoded, &runtime, &next, 0, None)
        .await
        .expect("a fresh worker does not receive the signed token");
    assert!(hidden.get("token").is_none());
    assert!(!hidden.to_string().contains(&again_encoded));
    assert!(!runtime.can_still_validate(&again).await);
    book.remove_activation(&next, rebound).await;
}

#[tokio::test]
async fn r4_h1_plain_guest_keeps_the_raw_token_path() {
    let _fixture = super::test_authority_guard().await;
    let runtime = manager();
    let id = unique("plain-guest");
    let token = mint(&runtime, &id, None);
    let encoded = token.to_base64().unwrap();
    assert!(
        super::worker_capability_line(&id, &encoded, &runtime, &id, 0, None)
            .await
            .is_none()
    );
    assert!(runtime.can_still_validate(&token).await);
}

#[tokio::test]
async fn r5_ended_history_releases_books_past_the_cap() {
    let grants = HomeGrants::new();
    // Exceed both the history cap and the old leaked-book allowance.
    let runs = super::grants::ENDED_CAP + super::grants::MAX_BOOKS + 32;
    for index in 0..runs {
        let name = format!("ended-{index}");
        grants.bind_worker(&name).await.unwrap();
        let generation = grants.generation(&name);
        grants.remove_activation(&name, generation).await;
        assert_eq!(grants.worker_posture(&name), WorkerPosture::Ended);
        assert_eq!(grants.bind_worker(&name).await, Err(GrantDeny::Closed));
        assert_eq!(grants.book_count_for_test(), 0);
        assert_eq!(
            grants.ended_count_for_test(),
            (index + 1).min(super::grants::ENDED_CAP)
        );
    }
    assert_eq!(grants.worker_posture("ended-0"), WorkerPosture::Open);
    let oldest_retained = format!("ended-{}", runs - super::grants::ENDED_CAP);
    assert_eq!(
        grants.worker_posture(&oldest_retained),
        WorkerPosture::Ended
    );
    assert_eq!(
        grants.bind_worker(&oldest_retained).await,
        Err(GrantDeny::Closed)
    );
    grants.bind_worker("next-fresh-worker").await.unwrap();
    assert!(grants.worker_bound("next-fresh-worker"));
}

#[test]
fn r4_low_replies_interleave_across_calls() {
    let mut session = Session::new("mix", 1);
    let mut seq = 1u64;
    let mut message = |op, call, total: Option<u64>, chunk: Option<Vec<u8>>| {
        let mut frame = blank(op, "mix", 1, seq);
        seq += 1;
        frame.call = Some(call);
        frame.total = total;
        frame.chunk = chunk;
        frame
    };
    session
        .bind(&message(Op::ReplyBegin, 1, Some(3), None))
        .unwrap();
    session
        .bind(&message(Op::ReplyBegin, 2, Some(1), None))
        .unwrap();
    session
        .bind(&message(Op::ReplyChunk, 1, None, Some(vec![1])))
        .unwrap();
    session
        .bind(&message(Op::ReplyChunk, 2, None, Some(vec![9])))
        .unwrap();
    session
        .bind(&message(Op::ReplyChunk, 1, None, Some(vec![2])))
        .unwrap();
    session
        .bind(&message(Op::ReplyEnd, 2, Some(1), None))
        .unwrap();
    session
        .bind(&message(Op::ReplyChunk, 1, None, Some(vec![3])))
        .unwrap();
    session
        .bind(&message(Op::ReplyEnd, 1, Some(3), None))
        .unwrap();
}

#[test]
fn r4_low_reply_begin_is_per_call_and_capped() {
    let mut session = Session::new("cap", 1);
    let mut allocated = false;
    let calls = super::MAX_CALLS as u64;
    for call in 1..=calls {
        let mut begin = blank(Op::ReplyBegin, "cap", 1, call);
        begin.call = Some(call);
        begin.total = Some(1);
        session.bind(&begin).unwrap();
    }
    let mut extra = blank(Op::ReplyBegin, "cap", 1, calls + 1);
    extra.call = Some(calls + 1);
    extra.total = Some(1);
    assert_eq!(
        session.bind_with(&extra, |_| {
            allocated = true;
            Vec::new()
        }),
        Err(CodecError::Full)
    );
    assert!(!allocated);
    let mut duplicate = blank(Op::ReplyBegin, "cap", 1, calls + 1);
    duplicate.call = Some(1);
    duplicate.total = Some(1);
    allocated = false;
    assert_eq!(
        session.bind_with(&duplicate, |_| {
            allocated = true;
            Vec::new()
        }),
        Err(CodecError::Duplicate("call".to_string()))
    );
    assert!(!allocated);
    let mut chunk = blank(Op::ReplyChunk, "cap", 1, calls + 1);
    chunk.call = Some(1);
    chunk.chunk = Some(vec![7]);
    session.bind(&chunk).unwrap();
    let mut end = blank(Op::ReplyEnd, "cap", 1, calls + 2);
    end.call = Some(1);
    end.total = Some(1);
    session.bind(&end).unwrap();
}

#[test]
fn r4_low_control_ops_pass_the_key_cap_and_zero_bytes_take_no_slot() {
    let mut budget = PipeBudget::default();
    for index in 0..255 {
        budget.admit(&format!("key-{index}"), Op::Call, 1).unwrap();
    }
    budget.admit("ghost", Op::Call, 0).unwrap();
    budget.admit("real", Op::Call, 1).unwrap();
    assert_eq!(budget.admit("real-2", Op::Call, 1), Err(CodecError::Full));
    budget.admit("stop-new", Op::Stop, 1).unwrap();
    budget.admit("revoke-new", Op::Revoke, 1).unwrap();
    budget.admit("stop-zero", Op::Stop, 0).unwrap();
    assert_eq!(
        budget.admit("after-zero-stop", Op::Call, 1),
        Err(CodecError::Full)
    );
}

#[test]
fn r4_m2_plan_wait_held_helper_follows_its_unix_callers() {
    let source = include_str!("../resource_bridge.rs");
    let marker = "pub(crate) fn plan_wait_held_for_test(";
    let position = source.find(marker).expect("plan wait helper");
    let attribute = source[..position]
        .rsplit_once("#[cfg(")
        .map(|(_, rest)| rest)
        .expect("cfg attribute");
    assert!(attribute.starts_with("all(test, unix))]"));
}

#[cfg(unix)]
#[test]
fn r5_v2_call_table_refuses_seventeenth_live_call() {
    let home = tempfile::tempdir().unwrap();
    let activation = unique("r5-call-cap");
    let mut running = Vec::new();
    for call_id in 1..=16 {
        running.push(
            super::start_call(home.path(), &activation, 1, call_id, false, || {
                while !super::calls::park_cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                serde_json::Value::Null
            })
            .unwrap(),
        );
    }
    let refused = super::start_call(home.path(), &activation, 1, 17, false, || {
        panic!("the seventeenth call must be refused before work starts")
    });
    assert_eq!(refused.err(), Some("full"));
    drop(running);
    // Joining the calls releases capacity for this same activation.
    let next = super::start_call(home.path(), &activation, 1, 17, false, || {
        serde_json::Value::Null
    })
    .unwrap();
    assert_eq!(
        next.recv(Duration::from_secs(2)),
        Some(serde_json::Value::Null)
    );
}

#[cfg(unix)]
#[test]
fn r5_v2_call_table_refuses_duplicate_live_call_id() {
    let home = tempfile::tempdir().unwrap();
    let activation = unique("r5-call-duplicate");
    let running = super::start_call(home.path(), &activation, 1, 1, false, || {
        while !super::calls::park_cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        serde_json::Value::Null
    })
    .unwrap();
    let refused = super::start_call(home.path(), &activation, 1, 1, false, || {
        panic!("a duplicate call must be refused before work starts")
    });
    assert_eq!(refused.err(), Some("reserved"));
    assert!(!running.is_cancelled());
    drop(running);
    let next = super::start_call(home.path(), &activation, 1, 1, false, || {
        serde_json::Value::Null
    })
    .unwrap();
    assert_eq!(
        next.recv(Duration::from_secs(2)),
        Some(serde_json::Value::Null)
    );
}
