use elastos_component_worker::{
    decode_body, decode_with, encode_message, CodecError, Message, Phase, PhaseGuard,
};
use serde_json::{json, Value};

fn load_body() -> Value {
    json!({"v":1,"op":"load","activation":"act","generation":1,"seq":1,
    "index":0,"total":2,"chunk":"YWI=", "admitted": {
        "manifest": {"schema":"elastos.capsule/v1","version":"1.0.0",
            "name":"test","role":"app","type":"wasm","entrypoint":"main.wasm"},
        "digest":vec![7;32],
        "limits":{"fuel":100,"memory_bytes":1024,"run_deadline_ms":500},
        "context":{"cid":"bafy-public","session":"session-public","device":"device-public"}
    }})
}

fn message(op: &str) -> Message {
    decode_body(
        json!({"v":1,"op":op,"activation":"act","generation":1,"seq":1})
            .to_string()
            .as_bytes(),
    )
    .unwrap()
}

#[test]
fn p213_protocol_round_trips_admitted_load() {
    let home = decode_body(load_body().to_string().as_bytes()).unwrap();
    let frame = encode_message(&home).unwrap();
    let worker = decode_body(&frame[4..]).unwrap();
    assert_eq!(encode_message(&worker).unwrap(), frame);
    let admitted = worker.admitted.as_ref().unwrap();
    assert_eq!(
        serde_json::to_value(admitted).unwrap(),
        serde_json::to_value(home.admitted.as_ref().unwrap()).unwrap()
    );
    assert_eq!(admitted.manifest.entrypoint, "main.wasm");
    assert_eq!(admitted.digest, [7; 32]);
    assert_eq!(admitted.limits.fuel, 100);
    assert_eq!(admitted.limits.memory_bytes, 1024);
    assert_eq!(admitted.limits.run_deadline_ms, 500);
    assert_eq!(admitted.context.cid.as_deref(), Some("bafy-public"));
    assert_eq!(admitted.context.session, "session-public");
    assert_eq!(admitted.context.device.as_deref(), Some("device-public"));
    let mut guard = PhaseGuard::default();
    assert!(matches!(
        guard.admit(&message("run")),
        Err(CodecError::Phase { .. })
    ));
    guard.admit(&worker).unwrap();
    assert!(matches!(
        guard.admit(&worker),
        Err(CodecError::Phase { .. })
    ));
    guard.admit(&message("run")).unwrap();
    assert!(guard.admit(&message("run")).is_err());
    assert!(guard.admit(&worker).is_err());
    guard.admit(&message("ended")).unwrap();
    for op in [
        "load",
        "run",
        "ready",
        "loaded",
        "started",
        "call",
        "reply-begin",
        "reply-chunk",
        "reply-end",
        "stream-open",
        "stream-pull",
        "stream-chunk",
        "stream-end",
        "ui-present",
        "ui-result",
        "cancel",
        "revoke",
        "event",
        "stop",
        "ended",
    ] {
        assert!(matches!(
            guard.admit(&message(op)),
            Err(CodecError::Phase { .. })
        ));
    }
    let body = load_body().to_string();
    for bad in [
        body.replacen("\"admitted\":{", "\"admitted\":{\"secret\":1,", 1),
        body.replacen("\"fuel\":100", "\"fuel\":100,\"fuel\":100", 1),
        body.replacen("\"entrypoint\":", "\"unknown\":0,\"entrypoint\":", 1),
        body.replacen("\"device\":", "\"device\":null,\"device\":", 1),
    ] {
        let mut built = false;
        assert!(
            decode_with(bad.as_bytes(), |_| built = true).is_err(),
            "{bad}"
        );
        assert!(!built);
    }
}

#[test]
fn grant_reply_is_closed_public_data() {
    let body = json!({"v":1,"op":"reply-begin","activation":"act","generation":1,"seq":1,
        "call":1,"total":1,"grant":{"handle":"opaque","resource":"elastos://notes/page",
            "actions":["read"],"max_uses":2,"expires_at_ms":1000}});
    let home = decode_body(body.to_string().as_bytes()).unwrap();
    let mut invalid_action = body.clone();
    invalid_action["grant"]["actions"] = json!(["unknown"]);
    assert!(decode_body(invalid_action.to_string().as_bytes()).is_err());
    let worker = decode_body(&encode_message(&home).unwrap()[4..]).unwrap();
    assert_eq!(
        serde_json::to_value(worker.grant.unwrap()).unwrap(),
        body["grant"]
    );
    for bad in [
        body.to_string()
            .replacen("\"handle\":", "\"token\":\"secret\",\"handle\":", 1),
        body.to_string()
            .replacen("\"max_uses\":2", "\"max_uses\":2,\"max_uses\":3", 1),
    ] {
        assert!(decode_body(bad.as_bytes()).is_err());
    }
}

#[test]
fn partial_load_cannot_run_or_restart_and_refusals_preserve_state() {
    let mut first = load_body();
    first["total"] = json!(4);
    let mut guard = PhaseGuard::default();
    guard
        .admit(&decode_body(first.to_string().as_bytes()).unwrap())
        .unwrap();
    assert!(guard.admit(&message("run")).is_err());
    assert!(guard
        .admit(&decode_body(first.to_string().as_bytes()).unwrap())
        .is_err());
    let mut last = first.clone();
    last.as_object_mut().unwrap().remove("admitted");
    last["index"] = json!(1);
    guard
        .admit(&decode_body(last.to_string().as_bytes()).unwrap())
        .unwrap();
    guard.admit(&message("run")).unwrap();
    guard.admit(&message("stop")).unwrap();
    assert!(guard.admit(&message("run")).is_err());
    guard.admit(&message("ended")).unwrap();
    assert!(guard.admit(&message("ended")).is_err());
}

#[test]
fn nested_manifest_and_metadata_types_are_closed() {
    for (path, value) in [
        ("resources", json!({"secret":1})),
        ("permissions", json!({"secret":1})),
        ("microvm", json!({"secret":1})),
    ] {
        let mut body = load_body();
        body["admitted"]["manifest"][path] = value;
        assert!(decode_body(body.to_string().as_bytes()).is_err());
    }
    for (field, value) in [
        ("digest", json!([1])),
        ("limits", json!({"fuel":-1})),
        ("context", json!({"session":"public","token":"secret"})),
    ] {
        let mut body = load_body();
        body["admitted"][field] = value;
        assert!(decode_body(body.to_string().as_bytes()).is_err());
    }
}

#[test]
fn p213_admitted_metadata_binds_only_the_first_chunk() {
    let mut first = load_body();
    first["total"] = json!(4);
    let mut missing = first.clone();
    missing.as_object_mut().unwrap().remove("admitted");
    let mut guard = PhaseGuard::default();
    assert_eq!(
        guard.admit(&decode_body(missing.to_string().as_bytes()).unwrap()),
        Err(CodecError::Field("admitted"))
    );
    guard
        .admit(&decode_body(first.to_string().as_bytes()).unwrap())
        .unwrap();
    first["index"] = json!(1);
    assert_eq!(
        guard.admit(&decode_body(first.to_string().as_bytes()).unwrap()),
        Err(CodecError::Field("admitted"))
    );
    first.as_object_mut().unwrap().remove("admitted");
    guard
        .admit(&decode_body(first.to_string().as_bytes()).unwrap())
        .unwrap();
    guard.admit(&message("run")).unwrap();
}

#[test]
fn p213_phase_boundaries_refuse_out_of_order_operations() {
    let operations = [
        "ready",
        "loaded",
        "started",
        "call",
        "reply-begin",
        "reply-chunk",
        "reply-end",
        "stream-open",
        "stream-pull",
        "stream-chunk",
        "stream-end",
        "ui-present",
        "ui-result",
        "cancel",
        "revoke",
        "event",
    ];
    for phase in [Phase::Fresh, Phase::Loading, Phase::Loaded, Phase::Stopping] {
        let mut guard = PhaseGuard::default();
        if phase != Phase::Fresh {
            let mut load = load_body();
            if phase == Phase::Loading {
                load["total"] = json!(4);
            }
            guard
                .admit(&decode_body(load.to_string().as_bytes()).unwrap())
                .unwrap();
            if phase == Phase::Stopping {
                guard.admit(&message("run")).unwrap();
                guard.admit(&message("stop")).unwrap();
            }
        }
        for op in operations {
            if (phase == Phase::Fresh && op == "ready")
                || (phase == Phase::Loaded && op == "loaded")
            {
                guard.admit(&message(op)).unwrap();
                continue;
            }
            let frame = message(op);
            assert_eq!(
                guard.admit(&frame),
                Err(CodecError::Phase {
                    phase,
                    op: frame.op
                })
            );
        }
        if phase == Phase::Stopping {
            let frame = message("stop");
            assert_eq!(
                guard.admit(&frame),
                Err(CodecError::Phase {
                    phase,
                    op: frame.op
                })
            );
        }
        guard.admit(&message("ended")).unwrap();
    }
    let mut guard = PhaseGuard::default();
    guard
        .admit(&decode_body(load_body().to_string().as_bytes()).unwrap())
        .unwrap();
    guard.admit(&message("run")).unwrap();
    for op in ["ready", "loaded"] {
        let frame = message(op);
        assert_eq!(
            guard.admit(&frame),
            Err(CodecError::Phase {
                phase: Phase::Running,
                op: frame.op
            })
        );
    }
    guard.admit(&message("stop")).unwrap();
    guard.admit(&message("ended")).unwrap();
}

#[test]
fn p213_execution_limits_refuse_unknown_fields_before_build() {
    let mut body = load_body();
    body["admitted"]["limits"]["unknown"] = json!(1);
    let mut built = false;
    assert!(matches!(
        decode_with(body.to_string().as_bytes(), |_| built = true),
        Err(CodecError::Json(_))
    ));
    assert!(!built);
}
