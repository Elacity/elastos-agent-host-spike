use super::*;
use crate::api::method_examples::{check, descriptor};

#[test]
fn method_examples_viewer() {
    let input = &descriptor("file-viewer", "file.open")["input_schema"];
    for field in ["uri", "objectUri"] {
        let uri = input["properties"][field]["examples"][0].as_str().unwrap();
        assert!(crate::file_viewer::may_be_opened(uri));
        assert!(crate::file_viewer::opens(uri));
        let wrong = uri.replacen("localhost://", "elsewhere://", 1);
        assert!(!crate::file_viewer::may_be_opened(&wrong));
    }
}

#[test]
fn method_examples_app_calls() {
    for (id, op) in [("room.view", "news"), ("message.send", "send")] {
        check("chat-room/app", id, |v| {
            chat_app::ChatCall::read(op, v).is_some()
        });
    }
    for (id, op) in [
        ("people.summary", "summary"),
        ("profile.update", "profile"),
        ("contacts.remove", "remove"),
    ] {
        check("people", id, |v| {
            people_app::PeopleCall::read(op, v).is_some()
        });
    }
    for (id, op) in [("shells.list", "look"), ("shell.switch", "change")] {
        check("system", id, |v| SystemCall::read(op, &v).is_some());
    }
    for app in ["services", "system"] {
        for (id, op) in [("offers.list", "list"), ("offer.change", "change")] {
            check(app, id, |v| SharingCall::read(op, &v).is_some());
        }
    }
}

#[test]
fn method_examples_model_requests() {
    let context = HomeLaunchTokenContext::for_test(
        "fixture",
        "fixture",
        None,
        "fixture",
        crate::auth::PrincipalKind::Human,
    );
    for (method, op) in [
        ("offers.list", "offers_list"),
        ("run.create", "runs_create"),
        ("run.get", "runs_get"),
        ("run.events", "runs_events"),
        ("run.cancel", "runs_cancel"),
    ] {
        for (target, id) in [("assistant/sealed", method), ("model-provider", op)] {
            check(target, id, |v| {
                let Ok(request) = normalize_model_provider_request(op, &v, &context, "assistant")
                else {
                    return false;
                };
                op != "runs_create"
                    || elastos_model_contract::validate_text_input_v2(&request["input"]).is_ok()
            });
        }
    }
}

#[test]
fn method_examples_home_views() {
    for app in ["home", "home-cli", "home-desk"] {
        check(app, "shell.switch", |input| {
            serde_json::from_value::<HomeActiveShellUpdate>(input).is_ok()
        });
    }
}

#[test]
fn method_examples_page_bodies() {
    use elastos_common::browser_protocol::{
        BrowserOpenRequest, BrowserPageCloseRequest, BrowserWebrtcSignalRequest,
    };
    // Deserialize plain request bodies only. No page, engine or connection.
    for app in ["browser", "browser/sealed"] {
        check(app, "page.open", |v| {
            serde_json::from_value::<BrowserOpenRequest>(v).is_ok()
        });
        check(app, "page.close", |v| {
            serde_json::from_value::<BrowserPageCloseRequest>(v).is_ok()
        });
        check(app, "display.attach", |v| {
            serde_json::from_value::<BrowserWebrtcSignalRequest>(v)
                .is_ok_and(|signal| gateway_browser::browser_webrtc_signal_value(signal).is_ok())
        });
    }
}
