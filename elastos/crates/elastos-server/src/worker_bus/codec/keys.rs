pub(super) fn vocabulary(key: &str) -> bool {
    matches!(
        key,
        "v" | "op"
            | "activation"
            | "generation"
            | "seq"
            | "call"
            | "index"
            | "total"
            | "chunk"
            | "stream"
            | "credit"
            | "media"
            | "document"
            | "handle"
            | "resource"
            | "action"
            | "code"
            | "error"
            | "end"
            | "admitted"
            | "grant"
    )
}

pub(super) fn allowed_keys(op: &str) -> Option<&'static [&'static str]> {
    Some(match op {
        "load" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "index",
            "total",
            "chunk",
            "admitted",
        ],
        "call" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "call",
            "resource",
            "action",
        ],
        "cancel" => &["v", "op", "activation", "generation", "seq", "call"],
        "reply-begin" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "call",
            "stream",
            "total",
            "grant",
        ],
        "stream-open" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "call",
            "stream",
            "total",
        ],
        "reply-chunk" | "stream-chunk" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "index",
            "total",
            "chunk",
            "stream",
            "call",
        ],
        "reply-end" | "stream-end" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "total",
            "stream",
            "call",
            "end",
            "error",
            "code",
        ],
        "stream-pull" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "stream",
            "credit",
        ],
        "ui-present" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "media",
            "document",
        ],
        "ui-result" | "event" | "revoke" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "handle",
            "resource",
            "action",
            "code",
            "error",
        ],
        "ready" | "loaded" | "run" | "started" | "stop" | "ended" => &[
            "v",
            "op",
            "activation",
            "generation",
            "seq",
            "code",
            "error",
        ],
        _ => return None,
    })
}
