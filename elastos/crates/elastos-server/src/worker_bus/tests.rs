use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use elastos_runtime::capability::token::TokenId;
use elastos_runtime::capability::{
    pending::GrantDuration, Action, CapabilityManager, CapabilityStore, ResourceId,
    TokenConstraints,
};
use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
use elastos_runtime::session::SessionId;

use super::calls::{
    arm_park_panic, arm_pause, call_is_cancelled, cancel_call, end_activation, pause_arrived,
    release_pause, request_stop, start_call, ParkPause,
};
use super::codec::{
    decode_with, CodecError, FrameDecoder, Message, Op, PipeBudget, Session, ACTIVATION_QUEUE,
    CODE_CAP, CONTROL_RESERVE, HOME_QUEUE, MAX_CHUNK_FRAME, MAX_ENCODED_FRAME, REPLY_CAP,
};
use super::grants::{CompleteGrant, EventOutcome, GrantDeny, HomeGrants};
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
    assert!(protocol_err.contains("depth cap 32"), "{protocol_err}");
    let mut built = 0;
    let result = decode_with(&nest(32), |_| built += 1);
    assert!(matches!(result, Err(CodecError::Depth(_))));
    assert_eq!(built, 0);
    let shallow_ok = super::codec::closed_json::reject_closed_json(&nest(7), 8, |key| key == "v");
    assert!(shallow_ok.is_ok(), "{shallow_ok:?}");
    let shallow_deep = super::codec::closed_json::reject_closed_json(&nest(8), 8, |key| key == "v");
    let shallow_err = shallow_deep.unwrap_err();
    assert!(shallow_err.contains("depth cap 8"), "{shallow_err}");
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
        .revoke_token("act-a", *token.id(), async { Ok(()) }, EventOutcome::Sent)
        .await
        .unwrap();
    let bumped = grants.generation("act-a");
    assert!(bumped > generation_before);
    grants
        .revoke_token("act-a", *token.id(), async { Ok(()) }, EventOutcome::Sent)
        .await
        .unwrap();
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

    let blocked = crate::api::handlers::capability::create_request_retiring(
        &store,
        &runtime,
        None,
        SessionId(unique("next")),
        resource.clone(),
        Action::Read,
        String::new(),
    )
    .await;
    assert!(blocked.is_denied());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let admitted = crate::api::handlers::capability::create_request_retiring(
        &store,
        &runtime,
        None,
        SessionId(unique("later")),
        resource,
        Action::Read,
        String::new(),
    )
    .await;
    assert!(admitted.is_pending(), "{admitted:?}");
    let still = store.list_requests().await;
    assert!(still
        .iter()
        .any(|request| { request.session_id.as_str() == spent_session && request.is_granted() }));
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
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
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
