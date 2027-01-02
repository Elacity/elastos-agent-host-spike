//! The screens of this app as Home's page reads them, kept in `screens.json`.
//! `scripts/inbox-screens-browser.mjs` draws them in a real browser, on a desk
//! and on a phone. When a screen changes, this test says so and writes the new
//! file beside it.

use serde_json::{json, Value};

use crate::ui::elements::{
    Arrangement, Body, ChoiceLook, Choose, Look, RowsLook, ShownOn, TextRole,
};
use crate::ui::types::{Badge, MomentLook, Span, Tone};
use crate::{Element, Row, RowsPart};

fn tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Neutral => "neutral",
        Tone::Accent => "accent",
        Tone::Good => "good",
        Tone::Warning => "warning",
        Tone::Bad => "bad",
    }
}

fn badge(badge: &Badge) -> Value {
    json!({ "label": badge.label, "tone": tone(badge.tone) })
}

fn spans(spans: &[Span]) -> Value {
    let span = |span: &Span| {
        let look = |look: MomentLook| match look {
            MomentLook::Day => "day",
            MomentLook::Clock => "clock",
            MomentLook::DayAndClock => "day_and_clock",
            MomentLook::Ago => "ago",
        };
        let when = span.when.as_ref();
        json!({
            "text": span.text, "style": span.style.bits(), "link": span.link,
            "when": when.map(|when| json!({ "at_ms": when.at_ms, "look": look(when.look) })),
        })
    };
    spans.iter().map(span).collect()
}

fn body(body: &Body) -> Value {
    let named = |name: &str, value: Value| json!({ name: value });
    match body {
        Body::Group(group) => named(
            "group",
            json!({
                "label": group.label, "accepts": 0, "scrolls": group.scrolls,
                "arrangement": match group.arrangement {
                    Arrangement::Column => "column",
                    Arrangement::Row => "row",
                    Arrangement::Toolbar => "toolbar",
                    Arrangement::Card => "card",
                    Arrangement::Section => "section",
                    other => panic!("Inbox uses {other:?} now; write it here"),
                },
            }),
        ),
        Body::Split(split) => named(
            "split",
            json!({
                "side_label": split.side_label, "main_label": split.main_label,
                "main_shown": split.main_shown,
            }),
        ),
        Body::Text(text) => named(
            "text",
            json!({
                "spans": spans(&text.spans),
                "role": match text.role {
                    TextRole::Heading(level) => json!({ "heading": level }),
                    TextRole::Paragraph => "paragraph".into(),
                    TextRole::Caption => "caption".into(),
                    other => panic!("Inbox uses {other:?} now; write it here"),
                },
            }),
        ),
        Body::Badge(it) => named("badge", badge(it)),
        Body::Status(status) => named(
            "status",
            json!({ "text": status.text, "tone": tone(status.tone) }),
        ),
        Body::Button(button) => named(
            "button",
            json!({
                "label": button.label, "icon": button.icon, "enabled": button.enabled,
                "menu": button.menu, "copies": button.copies, "badge": null,
                "look": match button.look {
                    Look::Plain => "plain",
                    Look::Primary => "primary",
                    Look::Quiet => "quiet",
                    Look::Danger => "danger",
                },
            }),
        ),
        Body::Choice(choice) => {
            assert_eq!(choice.look, ChoiceLook::Segments);
            let options = choice.options.iter().map(|option| {
                json!({
                    "key": option.key, "label": option.label, "detail": option.detail,
                    "icon": option.icon,
                })
            });
            named(
                "choice",
                json!({
                    "label": choice.label, "look": "segments", "many": choice.many,
                    "options": options.collect::<Vec<_>>(), "chosen": choice.chosen,
                    "enabled": choice.enabled,
                }),
            )
        }
        Body::Rows(rows) => {
            assert_eq!((rows.look, rows.choose), (RowsLook::List, Choose::One));
            named(
                "rows",
                json!({
                    "label": rows.label, "look": "list", "columns": [], "version": rows.version,
                    "total": rows.total, "choose": "one", "chosen": rows.chosen, "sort": null,
                    "opens": rows.opens, "drags": rows.drags, "accepts": 0, "menu": rows.menu,
                    "empty": rows.empty, "show": rows.show,
                }),
            )
        }
        other => panic!("Inbox uses {other:?} now; write it here"),
    }
}

pub fn elements(screen: &[Element]) -> Value {
    let element = |element: &Element| {
        let shown_on = match element.shown_on {
            ShownOn::EveryWidth => "every_width",
            ShownOn::PhoneOnly => "phone_only",
            ShownOn::WideOnly => panic!("Inbox uses it now; write it here"),
        };
        json!({
            "id": element.id, "parent": element.parent, "shown_on": shown_on,
            "body": body(&element.body),
        })
    };
    screen.iter().map(element).collect()
}

pub fn rows(part: &RowsPart) -> Value {
    let row = |row: &Row| {
        json!({
            "key": row.key, "cells": row.cells.iter().map(|cell| spans(cell)).collect::<Vec<_>>(),
            "picture": null, "picture_alt": row.picture_alt, "icon": row.icon,
            "badges": row.badges.iter().map(badge).collect::<Vec<_>>(), "buttons": [],
            "own": row.own, "level": row.level, "unfolded": row.unfolded, "enabled": row.enabled,
        })
    };
    let rows = part.rows.iter().map(row).collect::<Vec<_>>();
    json!({ "version": part.version, "first": part.first, "rows": rows })
}
