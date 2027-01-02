//! The words this app and Home share, in one place.

pub use elastos_capsule_os::v3::words::{
    check_link, Body, Button, Choice as Options, Choose, Dialog, Editor, Element, Event, Field,
    FieldKind, FileButton, Form, Group, Look, Menu, Moment, Page, Pick, Progress, RowButton, Rows,
    RowsLook, ShownOn, Split, Status, Tabs, Tells, Text, Toggle, Value as Given, MAX_CELL,
    MAX_LABEL, MAX_LINE, MAX_LINES, MAX_NOTE, MAX_PART, MAX_SPANS,
};
pub use elastos_capsule_os::v3::{
    Answer, Arrangement, Badge, Call, ChoiceLook, Column, ColumnWidth, Dropped, Drops, Ending,
    FileRef, Happening, Home, MenuItem, MomentLook, NewFile, OptionRow, Picture, Refused, Row,
    Service, Span, Style, Target, TextRole, Tone, Why, WindowWidth, Work,
};

/// The window the app starts with; it has no other.
pub const WINDOW: u32 = 0;

/// Asked again now, it may go.
pub fn passes(refused: &Refused) -> bool {
    matches!(refused.why, Why::Unavailable | Why::Timeout | Why::Internal)
}

/// Up to where there is something to read of a task that ended.
pub fn end_of(ending: &Ending) -> Option<u64> {
    match ending {
        Ending::Done(size) => Some(*size),
        // The last of it came with the end, and nobody says how much there is.
        // Behind it all is its end.
        Ending::Failed(_) => Some(u64::MAX),
        Ending::Cancelled => None,
    }
}

/// Home keeps what a task brought until a read finds its end, and an app has only
/// a few places for them.
pub async fn let_go(home: &impl Home, task: u64, ending: &Ending) {
    let Some(from) = end_of(ending) else {
        return;
    };
    // Without an answer it stays until the app ends, as it would anyway.
    let call = Call::ReadTask { task, from, max: 1 };
    let _ = home.call(call, Vec::new()).await;
}
