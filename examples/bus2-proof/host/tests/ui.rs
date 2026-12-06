//! Proof 3: ui.present draws one typed document. An image is a grant.
mod common;

use std::time::Duration;

use bus2_host::elastos::bus::types::InvokeRequest;
use bus2_host::elastos::bus::ui::{Block, Button, Image, Item, Nested, Span};
use bus2_host::objects::{request_grant, start_read};
use bus2_host::ui::{check_document, note_read, revoke, MAX_QUOTE_PARAGRAPHS, MAX_REVOKED};
use bus2_host::{
    run_resident, BusError, Event, Frame, HostState, Limits, Node, Outcome, Piece, StubObject,
    Ticker,
};
use wasmtime::component::Component;

const PHOTO: &str = "localhost://Users/self/Pictures/a.png";
const OTHER: &str = "localhost://Users/self/Pictures/b.png";
const NOTES: &str = "localhost://Users/self/Documents/notes.txt";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";

fn state() -> HostState {
    let mut state = HostState::default();
    for uri in [PHOTO, OTHER] {
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
        state
            .objects
            .insert(uri.to_string(), StubObject::new(PNG.to_vec()));
    }
    state
        .policy
        .push((NOTES.to_string(), vec!["read".to_string()]));
    state
        .objects
        .insert(NOTES.to_string(), StubObject::new(b"just text".to_vec()));
    state.credentials.push(common::licence(PNG));
    state
}

fn show(state: HostState, uris: &'static [&'static str]) -> Outcome {
    common::within(Duration::from_secs(30), async move {
        let engine = bus2_host::engine().unwrap();
        let _ticker = Ticker::start(&engine, Duration::from_millis(10));
        let component = Component::new(&engine, common::guest("bus2_photo_guest")).unwrap();
        run_resident(
            &engine,
            &component,
            state,
            Limits::default(),
            async |events| {
                for uri in uris {
                    events.send(Event::Message(uri.as_bytes().to_vec()));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            },
        )
        .await
        .unwrap()
    })
}

fn plain(text: &str) -> Span {
    Span::Plain(text.to_string())
}

fn image(id: &str) -> Vec<Block> {
    vec![Block::Image(Image {
        grant: id.to_string(),
        alt: String::new(),
    })]
}

#[test]
fn a_good_document_draws_one_frame_that_names_the_image_by_grant() {
    let outcome = show(state(), &[PHOTO]);
    assert_eq!(outcome.ending.reason(), "stopped");
    assert_eq!(
        outcome.state.frames,
        [Frame {
            nodes: vec![
                Node::Image {
                    grant: "grant:1".into(),
                    resource: PHOTO.into(),
                    alt: String::new(),
                },
                Node::Paragraph {
                    spans: vec![Piece {
                        style: "plain".into(),
                        text: format!("{} bytes", PNG.len()),
                    }],
                },
            ]
        }]
    );
}

#[test]
fn a_new_present_replaces_the_frame() {
    let outcome = show(state(), &[PHOTO, OTHER]);
    assert_eq!(outcome.state.frames.len(), 2);
    let on_screen = outcome.state.frames.last().unwrap();
    assert!(matches!(&on_screen.nodes[0], Node::Image { resource, .. } if resource == OTHER));
}

fn refused(state: &HostState, document: &[Block]) -> BusError {
    match check_document(state, document) {
        Ok(frame) => panic!("expected a refusal, drew {frame:?}"),
        Err(error) => error,
    }
}

#[test]
fn a_script_shaped_string_is_text() {
    let state = state();
    let frame = check_document(
        &state,
        &[Block::Paragraph(vec![plain("<script>alert(1)</script>")])],
    )
    .unwrap();
    assert_eq!(
        frame.nodes,
        vec![Node::Paragraph {
            spans: vec![Piece {
                style: "plain".into(),
                text: "<script>alert(1)</script>".into(),
            }],
        }]
    );
}

#[test]
fn an_image_needs_a_held_unrevoked_read_grant_on_an_image() {
    let mut state = state();
    let photo = request_grant(&mut state, PHOTO.into(), vec!["read".into()]).unwrap();
    let other = request_grant(&mut state, OTHER.into(), vec!["read".into()]).unwrap();
    let notes = request_grant(&mut state, NOTES.into(), vec!["read".into()]).unwrap();
    match refused(&state, &image(&photo.id)) {
        BusError::Denied(why) => assert!(why.contains("is not an image"), "{why}"),
        other => panic!("{other:?}"),
    }
    note_read(&mut state, &photo.id, PNG);
    note_read(&mut state, &other.id, PNG);
    note_read(&mut state, &notes.id, b"just text");
    assert!(check_document(&state, &image(&photo.id)).is_ok());
    assert!(check_document(&state, &image(&other.id)).is_ok());
    assert_eq!(
        refused(&state, &image("grant:99")),
        BusError::Denied("grant:99 is not a grant this guest holds".into())
    );
    match refused(&state, &image(&notes.id)) {
        BusError::Denied(why) => assert!(why.contains("is not an image"), "{why}"),
        other => panic!("{other:?}"),
    }
    state.grants[0].expires_at_ms = Some(5);
    state.now_ms = 5;
    match refused(&state, &image(&photo.id)) {
        BusError::Denied(why) => assert!(why.contains("expired"), "{why}"),
        other => panic!("{other:?}"),
    }
    state.now_ms = 0;
    state.grants[0].expires_at_ms = None;
    state.revoked.push(photo.id.clone());
    assert_eq!(
        refused(&state, &image(&photo.id)),
        BusError::Denied(format!("{} was revoked", photo.id))
    );
    for n in 0..40 {
        revoke(&mut state, &format!("old-{n}"));
    }
    match refused(&state, &image("old-0")) {
        BusError::Denied(why) => assert!(why.contains("not among the 32"), "{why}"),
        other => panic!("{other:?}"),
    }
    match refused(&state, &image("never")) {
        BusError::Denied(why) => {
            assert!(
                why.contains("not a grant") && !why.contains("not among the 32"),
                "{why}"
            )
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn bounds_refuse_an_empty_document_and_a_long_string() {
    let state = state();
    match refused(&state, &[]) {
        BusError::Invalid(why) => assert!(why.contains("1 to 32"), "{why}"),
        other => panic!("{other:?}"),
    }
    match refused(&state, &[Block::Paragraph(vec![plain(&"x".repeat(1001))])]) {
        BusError::Invalid(why) => assert!(why.contains("1000"), "{why}"),
        other => panic!("{other:?}"),
    }
    let nested = Block::List((
        false,
        vec![Item::Blocks(vec![Nested::List((
            true,
            vec![vec![plain("inside")]],
        ))])],
    ));
    assert!(check_document(&state, &[nested]).is_ok());
}

#[test]
fn quote_paragraphs_are_capped() {
    let state = state();
    let many = vec![Vec::new(); MAX_QUOTE_PARAGRAPHS + 1];
    match refused(&state, &[Block::Quote(many)]) {
        BusError::Invalid(why) => assert!(why.contains("32 quote paragraphs"), "{why}"),
        other => panic!("{other:?}"),
    }
    let fits = vec![Vec::new(); MAX_QUOTE_PARAGRAPHS];
    assert!(check_document(&state, &[Block::Quote(fits)]).is_ok());
}

#[test]
fn a_revoked_grant_cannot_be_reused_after_the_ring_moves_on() {
    let mut state = state();
    let photo = request_grant(&mut state, PHOTO.into(), vec!["read".into()]).unwrap();
    note_read(&mut state, &photo.id, PNG);
    assert!(check_document(&state, &image(&photo.id)).is_ok());
    revoke(&mut state, &photo.id);
    // Two full ring turns: the id leaves `revoked` for `dropped`, then leaves
    // `dropped` too. Only then does the held-grant check decide, so this test
    // fails if a revoke ever leaves the grant in `grants`.
    for n in 0..2 * MAX_REVOKED + 6 {
        revoke(&mut state, &format!("old-{n}"));
    }
    assert!(!state.revoked.contains(&photo.id));
    assert!(!state.dropped.contains(&photo.id));
    match refused(&state, &image(&photo.id)) {
        BusError::Denied(why) => assert!(why.contains("not a grant this guest holds"), "{why}"),
        other => panic!("{other:?}"),
    }
    let request = InvokeRequest {
        resource: PHOTO.into(),
        operation: "read".into(),
        grant: Some(photo.id.clone()),
        params: b"{\"max_bytes\":100}".to_vec(),
    };
    match start_read(&mut state, request, false) {
        Ok(_) => panic!("an evicted grant was streamed"),
        Err(BusError::Denied(why)) => {
            assert!(why.contains("not a grant this guest holds"), "{why}")
        }
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn buttons_obey_caps_and_grant_ownership_in_the_proof_host() {
    let state = state();
    let button = |action: String| {
        Block::Button(Button {
            action,
            label: vec![plain("Save")],
            grant: None,
        })
    };
    let valid: Vec<_> = (0..elastos_frame_rules::MAX_BUTTONS)
        .map(|i| button(format!("save-{i}")))
        .collect();
    assert!(check_document(&state, &valid).is_ok());
    let mut extra = valid;
    extra.push(button("extra".into()));
    assert!(check_document(&state, &extra).is_err());
    assert!(check_document(&state, &[button("save".into()), button("save".into())]).is_err());
    assert!(check_document(&state, &[button("Save".into())]).is_err());
    assert!(check_document(
        &state,
        &[Block::Button(Button {
            action: "save".into(),
            label: vec![plain("Save")],
            grant: Some("missing".into())
        })]
    )
    .is_err());
}
