//! Pattern 6 for the documents viewer: the reader is a resident Bus v2 guest
//! in the Bus v2 proof's stub host (`examples/bus2-proof/host`). It reads by
//! grant under its own cap, draws with `ui.present`, stops when its events
//! close, and does not starve a second guest.
// The Bus v2 proof's own test helpers (`guest`, `within`), used as they are.
#[path = "../../../../bus2-proof/host/tests/common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use bus2_host::{
    run_resident, BusError, Ending, Event, HostState, Limits, ListItem, Node, Outcome, StubObject,
    Ticker,
};
use wasmtime::component::Component;

const NOTES: &str = "localhost://Users/self/Documents/notes.md";
const BAD_NAME: &str = "localhost://Users/self/Documents/a\u{0001}.md";
const TODO: &str = "localhost://Users/self/Documents/todo.txt";
const TRIP: &str = "localhost://Users/self/Documents/trip.md";
const CAT: &str = "localhost://Users/self/Pictures/cat.png";
const GUEST_CAP: usize = 16 * 1024;

/// A guest built in the Bus v2 proof's own workspace (`verify.sh` builds it),
/// componentized: the proof's busy guest is used as it is.
fn proof_guest(name: &str) -> Vec<u8> {
    let path = common::root()
        .join("../../bus2-proof/target/wasm32-unknown-unknown/release")
        .join(format!("{name}.wasm"));
    let core = std::fs::read(&path)
        .unwrap_or_else(|err| panic!("{}: {err}; build it first (../verify.sh)", path.display()));
    bus2_host::componentize(&core).unwrap()
}

fn reader_state(docs: &[(&str, Vec<u8>)]) -> HostState {
    let mut state = HostState::default();
    for (uri, bytes) in docs {
        state
            .policy
            .push((uri.to_string(), vec!["read".to_string()]));
        state
            .objects
            .insert(uri.to_string(), StubObject::new(bytes.clone()));
    }
    state
}

/// Sends each URI as a message, waits `hold`, then closes the events.
fn read(state: HostState, uris: Vec<&'static str>, hold: Duration) -> (Outcome, Duration) {
    common::within(Duration::from_secs(30), async move {
        let engine = bus2_host::engine().unwrap();
        let _ticker = Ticker::start(&engine, Duration::from_millis(10));
        let component = Component::new(&engine, common::guest("docs_bus2_guest")).unwrap();
        let started = Instant::now();
        let outcome = run_resident(
            &engine,
            &component,
            state,
            Limits::default(),
            async move |events| {
                for uri in uris {
                    events.send(Event::Message(uri.as_bytes().to_vec()));
                }
                tokio::time::sleep(hold).await;
            },
        )
        .await
        .unwrap();
        (outcome, started.elapsed())
    })
}

fn pieces_value(spans: &[bus2_host::Piece]) -> Vec<serde_json::Value> {
    spans
        .iter()
        .map(|span| serde_json::json!({ "style": span.style, "text": span.text }))
        .collect()
}

/// The Home answer for these nodes: the same fields as `encode_frame`, and
/// no grant id. Compared with `fixtures/trip-frame.json`.
fn frame_value(nodes: &[Node]) -> serde_json::Value {
    serde_json::json!({
        "revision": 0,
        "nodes": nodes.iter().map(node_value).collect::<Vec<_>>()
    })
}

fn node_value(node: &Node) -> serde_json::Value {
    match node {
        Node::Heading { level, spans } => serde_json::json!({
            "kind": "heading",
            "level": level,
            "spans": pieces_value(spans),
        }),
        Node::Paragraph { spans } => serde_json::json!({
            "kind": "paragraph",
            "spans": pieces_value(spans),
        }),
        Node::Code { text } => serde_json::json!({ "kind": "code", "text": text }),
        Node::Quote { paragraphs } => serde_json::json!({
            "kind": "quote",
            "paragraphs": paragraphs.iter().map(|spans| pieces_value(spans)).collect::<Vec<_>>(),
        }),
        Node::List { ordered, items } => serde_json::json!({
            "kind": "list",
            "ordered": ordered,
            "items": items.iter().map(item_value).collect::<Vec<_>>(),
        }),
        Node::Button {
            action,
            spans,
            disabled,
        } => {
            serde_json::json!({ "kind":"button", "action":action, "spans":pieces_value(spans), "disabled":disabled })
        }
        Node::Entry {
            action,
            label,
            value,
        } => serde_json::json!({"kind":"entry", "action":action, "label":label, "value":value}),
        Node::Rule => serde_json::json!({ "kind": "rule" }),
        Node::Image { resource, alt, .. } => serde_json::json!({
            "kind": "image",
            "resource": resource,
            "alt": alt,
            "empty": false,
        }),
    }
}

fn item_value(item: &ListItem) -> serde_json::Value {
    match item {
        ListItem::Spans(spans) => serde_json::json!({ "spans": pieces_value(spans) }),
        ListItem::Blocks(blocks) => {
            serde_json::json!({ "blocks": blocks.iter().map(node_value).collect::<Vec<_>>() })
        }
    }
}

fn piece_text(spans: &[bus2_host::Piece]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

fn node_line(node: &Node) -> String {
    match node {
        Node::Button { spans, .. } | Node::Heading { spans, .. } | Node::Paragraph { spans } => {
            piece_text(spans)
        }
        Node::Entry { label, value, .. } => format!("{label}{value}"),
        Node::Code { text } => text.clone(),
        Node::Quote { paragraphs } => paragraphs
            .iter()
            .map(|paragraph| format!("> {}", piece_text(paragraph)))
            .collect::<Vec<_>>()
            .join("\n"),
        Node::List { ordered, items } => items
            .iter()
            .enumerate()
            .map(|(at, item)| {
                let text = match item {
                    ListItem::Spans(spans) => piece_text(spans),
                    ListItem::Blocks(blocks) => {
                        blocks.iter().map(node_line).collect::<Vec<_>>().join("\n")
                    }
                };
                if *ordered {
                    format!("{}. {text}", at + 1)
                } else {
                    format!("• {text}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Node::Rule => "—".to_string(),
        Node::Image { alt, resource, .. } => {
            if alt.is_empty() {
                resource.clone()
            } else {
                alt.clone()
            }
        }
    }
}

/// The text of each node of each frame.
fn frames(outcome: &Outcome) -> Vec<Vec<String>> {
    outcome
        .state
        .frames
        .iter()
        .map(|frame| frame.nodes.iter().map(node_line).collect())
        .collect()
}

#[test]
fn the_guest_imports_only_the_bus_v2_interfaces_it_uses() {
    let imports = bus2_host::admission::check_imports(&common::guest("docs_bus2_guest")).unwrap();
    println!("imports: {imports:?}");
    assert!(imports
        .iter()
        .all(|name| name.starts_with("elastos:bus/") && name.ends_with("@2.0.0")));
    for used in ["capabilities", "providers", "ui"] {
        assert!(
            imports.contains(&format!("elastos:bus/{used}@2.0.0")),
            "{used}"
        );
    }
}

/// The surface fixture's trip notes, plus the cat that fixture names, as a
/// localhost image the guest can be granted.
#[test]
fn the_trip_notes_are_the_surface_document_and_home_can_paint_them() {
    let kinds = "# Trip notes\n\nPack **boots**, *socks* and a `map`.\n\n- tent\n- stove\n\n\
                 1. drive\n2. walk\n\n> Leave early.\n\n---\n\n```\nfn go() {}\n```\n";
    let mut document = kinds.as_bytes().to_vec();
    document.extend(format!("![a cat]({CAT})\n").into_bytes());
    let png = b"\x89PNG\r\n\x1a\ncat".to_vec();
    let (outcome, _) = read(
        reader_state(&[(TRIP, document), (CAT, png)]),
        vec![TRIP],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    let painted = frame_value(&outcome.state.frames[0].nodes);
    let fixture: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../fixtures/trip-frame.json")).unwrap();
    assert_eq!(painted, fixture);
}

#[test]
fn a_resident_reader_shows_each_document_it_is_sent_and_stops_when_its_events_close() {
    let docs = [
        (NOTES, b"# Trip notes\n\nPack **boots**.\n\n- tent\n- stove\n\n1. drive\n\n> early\n\n---\n\n```\ncode\n```\n".to_vec()),
        (TODO, b"milk\nbread\n\nlater".to_vec()),
    ];
    let (outcome, _) = read(
        reader_state(&docs),
        vec![NOTES, TODO],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(
        frames(&outcome),
        [
            vec![
                "Trip notes",
                "Pack boots.",
                "• tent\n• stove",
                "1. drive",
                "> early",
                "—",
                "code"
            ],
            vec!["milk\nbread", "later"],
        ]
    );
    // One grant per document, read only.
    let granted: Vec<&str> = outcome
        .state
        .grants
        .iter()
        .map(|grant| grant.resource.as_str())
        .collect();
    assert_eq!(granted, [NOTES, TODO]);
    assert!(outcome
        .state
        .grants
        .iter()
        .all(|grant| grant.actions == ["read"]));
}

#[test]
fn markup_in_a_document_is_text_in_the_frame() {
    let hostile = "<script>alert(1)</script> \"quoted\" \\ [x](javascript:y) ![p](http://h/p.png)";
    let (outcome, _) = read(
        reader_state(&[(NOTES, hostile.as_bytes().to_vec())]),
        vec![NOTES],
        Duration::from_millis(50),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(
        frames(&outcome),
        [vec![
            "<script>alert(1)</script> \"quoted\" \\ x (javascript:y) [image: p]".to_string()
        ]]
    );
}

#[test]
fn a_document_not_shown_gets_a_frame_that_says_so_and_the_reader_goes_on() {
    let html = "localhost://Users/self/Documents/page.html";
    let binary = "localhost://Users/self/Documents/binary.md";
    let huge = "localhost://Users/self/Documents/huge.md";
    let mut state = reader_state(&[
        (html, b"<p>hi</p>".to_vec()),
        (binary, b"\0\x01\x02".to_vec()),
        (huge, vec![b'a'; GUEST_CAP + 1]),
        (NOTES, b"# kept".to_vec()),
    ]);
    state
        .policy
        .push((html.to_string(), vec!["read".to_string()]));
    let (outcome, _) = read(
        state,
        vec![html, binary, huge, NOTES],
        Duration::from_millis(100),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    let shown = frames(&outcome);
    assert_eq!(shown.len(), 4);
    assert!(
        shown[0][0].starts_with(&format!("Not shown: {html} is not a .md")),
        "{shown:?}"
    );
    assert!(shown[1][0].contains("is not UTF-8 text"), "{shown:?}");
    // The host refused it before any byte: over the guest's own cap.
    assert!(shown[2][0].contains("over the cap of 16384"), "{shown:?}");
    assert_eq!(shown[3], ["kept"]);
    // The wrong kind is not even asked for.
    assert!(!outcome
        .state
        .grants
        .iter()
        .any(|grant| grant.resource == html));
}

#[test]
fn the_reader_refuses_more_bytes_than_it_asked_for_even_if_they_arrive() {
    let mut state = reader_state(&[(NOTES, vec![b'a'; GUEST_CAP + 1])]);
    state.ignore_guest_cap = true;
    let (outcome, _) = read(state, vec![NOTES], Duration::from_millis(50));
    let shown = frames(&outcome);
    assert!(
        shown[0][0].contains("sent more than the 16384 bytes asked for"),
        "{shown:?}"
    );
}

#[test]
fn nothing_partial_is_shown_when_a_read_fails_at_the_end() {
    let mut state = reader_state(&[(NOTES, b"# grows".to_vec())]);
    // A file still being written: it grows past the cap while it is read.
    state.objects.get_mut(NOTES).unwrap().grows_by = GUEST_CAP;
    let (outcome, _) = read(state, vec![NOTES], Duration::from_millis(50));
    assert_eq!(outcome.ending, Ending::Stopped);
    let shown = frames(&outcome);
    assert_eq!(shown.len(), 1);
    assert!(shown[0][0].contains("grew past the cap"), "{shown:?}");
    assert!(!shown[0].iter().any(|node| node == "grows"), "{shown:?}");
}

#[test]
fn a_refused_grant_ends_the_run_with_its_reason() {
    let mut state = reader_state(&[(NOTES, b"# a".to_vec())]);
    state.policy.clear();
    let (outcome, _) = read(state, vec![NOTES], Duration::from_millis(50));
    match &outcome.ending {
        Ending::ReturnedError(BusError::Denied(why)) => assert!(why.contains(NOTES), "{why}"),
        other => panic!("expected a denied ending, got {other:?}"),
    }
    assert!(outcome.state.frames.is_empty());
}

#[test]
fn the_model_maximum_document_is_cut_and_the_reader_continues() {
    let mut text = String::new();
    text.push_str(&"- a\n".repeat(256));
    text.push('\n');
    // 256 spans, the model's span cap. See `spans_256`.
    text.push_str(&spans_256());
    text.push_str("\n\n```\n");
    text.push_str(&"b".repeat(2000));
    text.push_str("\n```\n\n");
    text.push_str(&"x\n\n".repeat(509));
    assert!(text.len() <= GUEST_CAP, "{}", text.len());
    let (outcome, _) = read(
        reader_state(&[(NOTES, text.into_bytes())]),
        vec![NOTES],
        Duration::from_millis(200),
    );
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let flat = frames(&outcome)[0].join("\n");
    assert_eq!(
        flat.matches("… more content is not shown").count(),
        1,
        "{flat}"
    );
    assert!(
        !flat.contains('b'),
        "later code stays outside the prefix: {flat}"
    );
    assert_no_empty(frames(&outcome));
}

/// Two lists the model accepts (32 items each). The frame's item cap is 32,
/// so the second list is a "more items" line and is not empty.
#[test]
fn two_legal_lists_keep_a_more_line_for_the_second() {
    let mut text = String::new();
    text.push_str(&"- a\n".repeat(32));
    text.push_str(&"1. b\n".repeat(32));
    let (outcome, _) = read(
        reader_state(&[(NOTES, text.into_bytes())]),
        vec![NOTES],
        Duration::from_millis(200),
    );
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let shown = frames(&outcome);
    let flat = shown[0].join("\n");
    assert!(flat.contains("• a"), "{flat}");
    assert_eq!(
        flat.matches("… more content is not shown").count(),
        1,
        "{flat}"
    );
    assert!(!flat.contains("1. b") && !flat.contains("• b"), "{flat}");
    assert_no_empty(shown);
}

/// One list item of 256 spans, the number the model allows. The frame keeps
/// 63 content spans and uses the final span for its notice.
#[test]
fn a_list_item_of_256_spans_keeps_a_more_line() {
    let text = format!("- {}\n", spans_256());
    let (outcome, _) = read(
        reader_state(&[(NOTES, text.into_bytes())]),
        vec![NOTES],
        Duration::from_millis(200),
    );
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let shown = frames(&outcome);
    let flat = shown[0].join("\n");
    assert_eq!(
        flat.matches("… more content is not shown").count(),
        1,
        "{flat}"
    );
    assert_eq!(
        flat.matches('a').count(),
        32,
        "63 content spans keep 32 code spans"
    );
    assert_no_empty(shown);
}

/// A paragraph that fills the span budget, then a list. The single final
/// notice reports the cut, and the later list stays outside the prefix.
#[test]
fn a_full_span_budget_still_names_the_list_that_follows() {
    let mut text = String::new();
    text.push_str(&spans_n(64));
    text.push_str("\n\n");
    text.push_str(&"- item\n".repeat(4));
    let (outcome, _) = read(
        reader_state(&[(NOTES, text.into_bytes())]),
        vec![NOTES],
        Duration::from_millis(200),
    );
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let shown = frames(&outcome);
    let flat = shown[0].join("\n");
    assert_eq!(
        flat.matches("… more content is not shown").count(),
        1,
        "{flat}"
    );
    assert!(
        !flat.contains("item"),
        "the list follows the first cut: {flat}"
    );
    assert_no_empty(shown);
}

/// `ui.present` returning Invalid draws the fallback line. The document that
/// did not fit is not stored, and the next document still is.
#[test]
fn a_present_the_host_refuses_is_shown_as_more_and_the_reader_continues() {
    let mut state = reader_state(&[(NOTES, b"# kept\n".to_vec()), (TODO, b"second\n".to_vec())]);
    state.refuse_next_present = Some(bus2_host::ui::ANSWER_DOES_NOT_FIT.into());
    let (outcome, _) = read(state, vec![NOTES, TODO], Duration::from_millis(300));
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let flat = frames(&outcome)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(flat.contains("more is not shown"), "{flat}");
    assert!(flat.contains("second"), "{flat}");
    assert!(!flat.contains("kept"), "{flat}");
}

/// A refusal that is not a limit is a plain line. It does not say "more".
#[test]
fn a_present_refused_for_another_reason_is_a_plain_line() {
    let mut state = reader_state(&[(NOTES, b"# kept\n".to_vec()), (TODO, b"second\n".to_vec())]);
    state.refuse_next_present = Some("a heading level is 1 to 6".into());
    let (outcome, _) = read(state, vec![NOTES, TODO], Duration::from_millis(300));
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let flat = frames(&outcome)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        flat.contains("Not shown: this document could not be displayed"),
        "{flat}"
    );
    assert!(!flat.contains("more"), "{flat}");
    assert!(flat.contains("second"), "{flat}");
}

/// A control character in the document name is not a limit. The line does not
/// say "more", and it does not repeat the name.
#[test]
fn a_control_character_in_the_document_name_is_a_plain_line() {
    let (outcome, _) = read(
        reader_state(&[(NOTES, b"# kept\n".to_vec())]),
        vec![BAD_NAME, NOTES],
        Duration::from_millis(200),
    );
    assert_eq!(outcome.ending, Ending::Stopped, "{:?}", outcome.ending);
    let flat = frames(&outcome)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        flat.contains("Not shown: the name has a control character"),
        "{flat}"
    );
    assert!(!flat.contains("more is not shown"), "{flat}");
    assert!(!flat.chars().any(|ch| ch == '\u{0001}'), "{flat}");
    assert!(flat.contains("kept"), "{flat}");
}

/// `n` spans, with `n` even and at least 2. Each pair is a code span `a` and
/// a plain space, and the last pair is a code span `a` plus a plain `x` so
/// the line does not end in a space the parser would trim off.
fn spans_n(n: usize) -> String {
    assert!(
        n >= 2 && n.is_multiple_of(2),
        "span count must be a positive even number"
    );
    let pairs = n / 2;
    let mut text = "`a` ".repeat(pairs - 1);
    text.push_str("`a`x");
    text
}

/// Exactly 256 spans: the most one block may hold.
fn spans_256() -> String {
    spans_n(256)
}

fn assert_no_empty(shown: Vec<Vec<String>>) {
    for frame in shown {
        for line in frame {
            assert!(!line.is_empty(), "an empty list is not drawn");
        }
    }
}

#[test]
fn a_long_document_is_cut_to_one_frame_and_the_frame_says_so() {
    let long: String = (0..40).map(|n| format!("paragraph {n}\n\n")).collect();
    let (outcome, _) = read(
        reader_state(&[(NOTES, long.into_bytes())]),
        vec![NOTES],
        Duration::from_millis(50),
    );
    assert_eq!(outcome.ending, Ending::Stopped);
    let shown = frames(&outcome);
    assert_eq!(shown[0].len(), 32);
    assert_eq!(shown[0][0], "paragraph 0");
    assert!(
        shown[0][31] == "… more content is not shown",
        "{:?}",
        shown[0][31]
    );
}

#[test]
fn a_busy_guest_does_not_starve_the_reader() {
    let ((busy, busy_ended), (reader, reader_ended)) =
        common::within(Duration::from_secs(30), async {
            let engine = bus2_host::engine().unwrap();
            let _ticker = Ticker::start(&engine, Duration::from_millis(10));
            let busy = Component::new(&engine, proof_guest("bus2_busy_guest")).unwrap();
            let reader = Component::new(&engine, common::guest("docs_bus2_guest")).unwrap();
            let started = Instant::now();
            let busy_limits = Limits {
                max_ticks: 100,
                grace: Duration::from_secs(10),
                ..Limits::default()
            };
            let a = async {
                let outcome = run_resident(
                    &engine,
                    &busy,
                    HostState::default(),
                    busy_limits,
                    async |_events| {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    },
                )
                .await
                .unwrap();
                (outcome, started.elapsed())
            };
            let b = async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let state = reader_state(&[(NOTES, b"# notes\n\ntext".to_vec())]);
                let outcome =
                    run_resident(&engine, &reader, state, Limits::default(), async |events| {
                        events.send(Event::Message(NOTES.as_bytes().to_vec()));
                    })
                    .await
                    .unwrap();
                (outcome, started.elapsed())
            };
            tokio::join!(a, b)
        });
    println!("reader done after {reader_ended:?}; busy guest ended after {busy_ended:?}");
    assert_eq!(reader.ending, Ending::Stopped);
    assert_eq!(reader.state.frames.len(), 1);
    assert!(
        reader_ended < Duration::from_millis(300),
        "{reader_ended:?}"
    );
    assert_eq!(busy.ending, Ending::EpochDeadline);
    assert!(busy_ended >= Duration::from_millis(900), "{busy_ended:?}");
}

#[test]
fn more_images_than_held_grants_render_the_kept_prefix() {
    let cap = bus2_host::objects::MAX_HELD_GRANTS;
    let images: Vec<_> = (0..cap + 9)
        .map(|at| format!("localhost://Users/self/Pictures/{at}.png"))
        .collect();
    let document = images
        .iter()
        .enumerate()
        .map(|(at, uri)| format!("![image {at}]({uri})\n"))
        .collect::<String>();
    assert!(document.len() < GUEST_CAP);
    let mut docs = vec![(NOTES, document.into_bytes())];
    docs.extend(
        images
            .iter()
            .map(|uri| (uri.as_str(), b"\x89PNG\r\n\x1a\nimage".to_vec())),
    );
    let (outcome, _) = read(reader_state(&docs), vec![NOTES], Duration::from_millis(100));
    assert_eq!(outcome.ending, Ending::Stopped);
    assert_eq!(outcome.state.frames.len(), 1);
    let nodes = &outcome.state.frames[0].nodes;
    assert_eq!(nodes.len(), 32);
    for (at, node) in nodes[..31].iter().enumerate() {
        let Node::Image {
            grant,
            resource,
            alt,
        } = node
        else {
            panic!("{node:?}")
        };
        assert_eq!(resource, &images[at]);
        assert_eq!(alt, &format!("image {at}"));
        assert!(outcome.state.grants.iter().any(|held| held.id == *grant));
        assert!(!outcome.state.dropped.contains(grant));
    }
    assert_eq!(node_line(&nodes[31]), "… more content is not shown");
    let reads: Vec<_> = outcome
        .state
        .reads
        .iter()
        .map(|read| read.resource.as_str())
        .collect();
    let expected: Vec<_> = std::iter::once(NOTES)
        .chain(images[..31].iter().map(String::as_str))
        .collect();
    assert_eq!(reads, expected);
    assert_eq!(outcome.state.grants.len(), cap);
}
