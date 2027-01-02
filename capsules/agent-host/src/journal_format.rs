//! The format of the journal: its limits, its records, and how they are written and read.

use super::*;

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const SYSTEM_HEAD: &str = "You are the ElastOS agent host.";

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    System,
    User,
    Assistant,
    ToolResult,
}

/// The typed kind of a log node (journal format 2). A kind is never read out
/// of text: every reader matches on it, so a person's message can never read
/// as a record. Kinds that carry fields keep them here. `text` on the node is
/// the free text of the kinds that have one (see `kind_has_text`) and is empty
/// for the others. What the model sees is `render_record`, never `text` alone.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NodeSource {
    Head,
    InHistory,
    Message,
    Snapshot,
    Skill,
    TurnMarker,
    StepMarker(u64),
    CompactionCheckpoint,
    /// A read: its typed fields; `text` is the text it showed.
    Observation(Observation),
    Todo,
    PlanEntered,
    PlanExitAsked,
    Goal,
    Spill {
        resource: String,
        version: u64,
    },
    Inbox(InboxAnswer),
    Refused {
        reason: String,
        what: String,
    },
    /// A later system line (`admit_system` with `in_history`). Only the host
    /// writes it; no person's, model's or tool's text becomes this kind.
    SystemLine,
}

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SurfaceNode {
    pub(super) role: Role,
    pub(super) text: String,
    pub(super) source: NodeSource,
}

/// A step the host has recorded and has not been granted to run.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepState {
    Prepared,
    NotStarted,
    Denied,
    Cancelled,
    Dispatched,
    SettlementUnknown,
}

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProposalKind {
    Unspecified,
    Read,
    Edit,
    Run,
    Restore,
    Hosted,
    Child,
    Init,
    JournalAppend,
}

#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) id: u64,
    pub(super) state: StepState,
    pub(super) kind: ProposalKind,
    pub(super) resource: String,
    pub(super) grant: Option<String>,
    pub(super) effect_id: u64,
    pub(super) has_result: bool,
    pub(super) old: String,
    pub(super) new: String,
    pub(super) argv: Vec<String>,
    pub(super) parent_id: Option<u64>,
    pub(super) seat: String,
    pub(super) seen_version: Option<u64>,
    pub(super) inbox: String,
}

/// One turn. The id is the turn's own number. It is not the series epoch.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Turn {
    pub(super) id: u64,
    pub(super) steps: Vec<u64>,
}

/// Append-only model history plus the cache epoch. Epoch 0 means no series yet.
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Journal {
    pub(super) events: Vec<SurfaceNode>,
    pub(super) epoch: u64,
    pub(super) steps: Vec<Step>,
    pub(super) turns: Vec<Turn>,
    pub(super) markers: Vec<SurfaceNode>,
    pub(super) compaction_open: bool,
    pub(super) compact_backup: Option<(Vec<SurfaceNode>, u64)>,
    pub(super) compact_pending: Option<Vec<SurfaceNode>>,
}

/// The kind byte of journal format 2. 17 and 18 are kept for OMP idea 2
/// (child budget, child stop) and are refused until it is built. A later
/// system line is 19.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn source_tag(source: &NodeSource) -> u8 {
    match source {
        NodeSource::Head => 1,
        NodeSource::InHistory => 2,
        NodeSource::Message => 3,
        NodeSource::Snapshot => 4,
        NodeSource::Skill => 5,
        NodeSource::TurnMarker => 6,
        NodeSource::StepMarker(_) => 7,
        NodeSource::CompactionCheckpoint => 8,
        NodeSource::Observation(_) => 9,
        NodeSource::Todo => 10,
        NodeSource::PlanEntered => 11,
        NodeSource::PlanExitAsked => 12,
        NodeSource::Goal => 13,
        NodeSource::Spill { .. } => 14,
        NodeSource::Inbox(_) => 15,
        NodeSource::Refused { .. } => 16,
        NodeSource::SystemLine => 19,
    }
}

/// Every kind fixes its role: the head and a later system line are system
/// nodes, history is an assistant line or a tool result, and every other
/// kind is a user node.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn role_fits(source: &NodeSource, role: Role) -> bool {
    match source {
        NodeSource::Head | NodeSource::SystemLine => role == Role::System,
        NodeSource::InHistory => matches!(role, Role::Assistant | Role::ToolResult),
        _ => role == Role::User,
    }
}

/// The kinds whose node carries free text. The others keep `text` empty.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn kind_has_text(source: &NodeSource) -> bool {
    !matches!(
        source,
        NodeSource::TurnMarker
            | NodeSource::StepMarker(_)
            | NodeSource::Spill { .. }
            | NodeSource::Inbox(_)
            | NodeSource::Refused { .. }
    )
}

/// The rendering table of journal format 2: the only place that builds the
/// text the model sees for a record. It changes only together with
/// `JOURNAL_FORMAT` (see `RENDERING_FORMAT` and the golden tests), because it
/// is in the cached prefix. Markers and reads are not visible: they render as
/// nothing. No function turns this text back into a kind.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn render_record(node: &SurfaceNode) -> String {
    match &node.source {
        NodeSource::Head
        | NodeSource::InHistory
        | NodeSource::SystemLine
        | NodeSource::Message
        | NodeSource::Snapshot
        | NodeSource::Skill
        | NodeSource::CompactionCheckpoint => node.text.clone(),
        NodeSource::TurnMarker | NodeSource::StepMarker(_) | NodeSource::Observation(_) => {
            String::new()
        }
        NodeSource::Todo => format!("todo: {}", node.text),
        NodeSource::PlanEntered => format!("plan entered: {}", node.text),
        NodeSource::PlanExitAsked => format!("plan exit asked: {}", node.text),
        NodeSource::Goal => format!("goal: {}", node.text),
        NodeSource::Spill { resource, version } => format!("spill: {resource} version {version}"),
        NodeSource::Inbox(answer) => format!("inbox: {}", answer.name()),
        NodeSource::Refused { reason, what } => format!("refused: {reason} ({what})"),
    }
}

/// Role tags in the log. Assistant is 3 and a tool result is 4.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn role_tag(role: Role) -> u8 {
    match role {
        Role::System => 1,
        Role::User => 2,
        Role::Assistant => 3,
        Role::ToolResult => 4,
    }
}

/// Format 2 of the UsersAI journal object (`JOURNAL.md`).
/// The bytes are a header, hash-linked
/// records, and the head hash. Every node has a typed kind. A grant string
/// is never encoded, so a decoded step has no grant until Runtime grants it
/// again. Format 1 is refused with `FORMAT_1_REASON`; nothing migrates it.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const JOURNAL_MAGIC: &[u8; 4] = b"EAHJ";
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const JOURNAL_FORMAT: u16 = 2;
/// The reason a stored format 1 journal is refused, shown to the person.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const FORMAT_1_REASON: &str = "journal format 1 not supported; start a new task";
/// Bytes cross the Runtime bridge as a JSON number array, up to four characters
/// per byte ("255,"), inside a 1 MiB frame. 192 KiB of 0xFF fits; 256 KiB does not.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const JOURNAL_CAP: usize = 192 * 1024;
/// magic, format, epoch, compaction_open, backup (flag + epoch), pending,
/// cancelled_from (flag + step id), task_budget (flag + requests + seconds),
/// depth, prev_head, record count.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) const JOURNAL_HEADER: usize =
    4 + 2 + 8 + 1 + 1 + 8 + 1 + (1 + 8) + (1 + 4 + 8) + 1 + 32 + 4;

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn put_str(out: &mut Vec<u8>, text: &str) -> Option<()> {
    out.extend_from_slice(&u32::try_from(text.len()).ok()?.to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    Some(())
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn put_opt(out: &mut Vec<u8>, value: Option<u64>) {
    out.push(u8::from(value.is_some()));
    out.extend_from_slice(&value.unwrap_or(0).to_le_bytes());
}

/// A node as format 2 bytes: role, kind, then the kind's fields. A node whose
/// role does not fit its kind, or that has text its kind does not carry, or a
/// read whose fields do not fit its text, gives nothing.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn node_payload(node: &SurfaceNode) -> Option<Vec<u8>> {
    if !role_fits(&node.source, node.role) || !kind_has_text(&node.source) && !node.text.is_empty()
    {
        return None;
    }
    let mut out = vec![role_tag(node.role), source_tag(&node.source)];
    match &node.source {
        NodeSource::TurnMarker => {}
        NodeSource::StepMarker(id) => out.extend_from_slice(&id.to_le_bytes()),
        NodeSource::Observation(row) => {
            if !observation_fits(row, &node.text) {
                return None;
            }
            put_str(&mut out, &row.resource)?;
            out.extend_from_slice(&row.version.to_le_bytes());
            out.extend_from_slice(&row.text_hash);
            out.push(u8::from(row.revision.is_some()));
            put_str(&mut out, row.revision.as_deref().unwrap_or(""))?;
            out.push(u8::from(row.window.is_some()));
            let (first, count) = row.window.unwrap_or((0, 0));
            out.extend_from_slice(&first.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.push(u8::from(row.cut));
            put_str(&mut out, &node.text)?;
        }
        NodeSource::Spill { resource, version } => {
            put_str(&mut out, resource)?;
            out.extend_from_slice(&version.to_le_bytes());
        }
        NodeSource::Inbox(answer) => out.push(answer.tag()),
        NodeSource::Refused { reason, what } => {
            put_str(&mut out, reason)?;
            put_str(&mut out, what)?;
        }
        _ => put_str(&mut out, &node.text)?,
    }
    Some(out)
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn state_tag(state: StepState) -> u8 {
    match state {
        StepState::Prepared => 1,
        StepState::NotStarted => 2,
        StepState::Denied => 3,
        StepState::Cancelled => 4,
        StepState::Dispatched => 5,
        StepState::SettlementUnknown => 6,
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn kind_tag(kind: ProposalKind) -> u8 {
    match kind {
        ProposalKind::Unspecified => 1,
        ProposalKind::Read => 2,
        ProposalKind::Edit => 3,
        ProposalKind::Run => 4,
        ProposalKind::Restore => 5,
        ProposalKind::Hosted => 6,
        ProposalKind::Child => 7,
        ProposalKind::Init => 8,
        ProposalKind::JournalAppend => 9,
    }
}

/// The step without its grant. `grant` has no field in the bytes.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn step_payload(step: &Step) -> Option<Vec<u8>> {
    let mut out = step.id.to_le_bytes().to_vec();
    out.push(state_tag(step.state));
    out.push(kind_tag(step.kind));
    put_str(&mut out, &step.resource)?;
    out.extend_from_slice(&step.effect_id.to_le_bytes());
    out.push(u8::from(step.has_result));
    put_str(&mut out, &step.old)?;
    put_str(&mut out, &step.new)?;
    out.extend_from_slice(&u32::try_from(step.argv.len()).ok()?.to_le_bytes());
    for arg in &step.argv {
        put_str(&mut out, arg)?;
    }
    put_opt(&mut out, step.parent_id);
    put_str(&mut out, &step.seat)?;
    put_opt(&mut out, step.seen_version);
    put_str(&mut out, &step.inbox)?;
    // Room for OMP idea 2, empty until it is built: depth, budget (flag,
    // requests, seconds), requests_used, stop.
    out.push(0);
    out.extend_from_slice(&[0; 1 + 4 + 8]);
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.push(0);
    Some(out)
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn turn_payload(turn: &Turn) -> Option<Vec<u8>> {
    let mut out = turn.id.to_le_bytes().to_vec();
    out.extend_from_slice(&u32::try_from(turn.steps.len()).ok()?.to_le_bytes());
    for step in &turn.steps {
        out.extend_from_slice(&step.to_le_bytes());
    }
    Some(out)
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn journal_link(previous: &[u8; 32], tag: u8, payload: &[u8]) -> Option<[u8; 32]> {
    let mut message = previous.to_vec();
    message.push(tag);
    message.extend_from_slice(&u32::try_from(payload.len()).ok()?.to_le_bytes());
    message.extend_from_slice(payload);
    Some(sha256(&message))
}

/// Encode a journal as format 1. `prev_head` is the head of the version this
/// one replaces, or zeros for the first. More than the cap returns nothing.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn encode_journal(journal: &Journal, prev_head: &[u8; 32]) -> Option<Vec<u8>> {
    let mut records: Vec<(u8, Vec<u8>)> = Vec::new();
    for node in &journal.events {
        records.push((1, node_payload(node)?));
    }
    for node in &journal.markers {
        records.push((2, node_payload(node)?));
    }
    for step in &journal.steps {
        records.push((3, step_payload(step)?));
    }
    for turn in &journal.turns {
        records.push((4, turn_payload(turn)?));
    }
    for node in journal.compact_backup.iter().flat_map(|(nodes, _)| nodes) {
        records.push((5, node_payload(node)?));
    }
    for node in journal.compact_pending.iter().flatten() {
        records.push((6, node_payload(node)?));
    }
    let mut out = JOURNAL_MAGIC.to_vec();
    out.extend_from_slice(&JOURNAL_FORMAT.to_le_bytes());
    out.extend_from_slice(&journal.epoch.to_le_bytes());
    out.push(u8::from(journal.compaction_open));
    put_opt(
        &mut out,
        journal.compact_backup.as_ref().map(|(_, epoch)| *epoch),
    );
    out.push(u8::from(journal.compact_pending.is_some()));
    // Room for OMP idea 2, empty until it is built: cancelled_from (flag and
    // step id), task_budget (flag, requests, seconds), depth.
    out.extend_from_slice(&[0; 1 + 8]);
    out.extend_from_slice(&[0; 1 + 4 + 8]);
    out.push(0);
    out.extend_from_slice(prev_head);
    out.extend_from_slice(&u32::try_from(records.len()).ok()?.to_le_bytes());
    let mut link = sha256(&out);
    for (tag, payload) in &records {
        link = journal_link(&link, *tag, payload)?;
        out.push(*tag);
        out.extend_from_slice(&u32::try_from(payload.len()).ok()?.to_le_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(&link);
        if out.len() > JOURNAL_CAP {
            return None;
        }
    }
    out.extend_from_slice(&link);
    (out.len() <= JOURNAL_CAP).then_some(out)
}

/// A cursor over bytes. Every read past the end is `truncated`.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) struct JournalReader<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) at: usize,
}

#[cfg(any(test, target_arch = "wasm32"))]
impl<'a> JournalReader<'a> {
    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self.at.checked_add(len).ok_or("truncated")?;
        let slice = self.bytes.get(self.at..end).ok_or("truncated")?;
        self.at = end;
        Ok(slice)
    }

    pub(super) fn byte(&mut self) -> Result<u8, &'static str> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn flag(&mut self) -> Result<bool, &'static str> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("record"),
        }
    }

    pub(super) fn u32(&mut self) -> Result<u32, &'static str> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| "truncated")?,
        ))
    }

    pub(super) fn u64(&mut self) -> Result<u64, &'static str> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| "truncated")?,
        ))
    }

    pub(super) fn hash(&mut self) -> Result<[u8; 32], &'static str> {
        self.take(32)?.try_into().map_err(|_| "truncated")
    }

    pub(super) fn text(&mut self) -> Result<String, &'static str> {
        let len = usize::try_from(self.u32()?).map_err(|_| "record")?;
        let bytes = self.take(len).map_err(|_| "record")?;
        Ok(std::str::from_utf8(bytes)
            .map_err(|_| "record")?
            .to_string())
    }

    /// A flag and a value. With the flag off, the value must be zero.
    pub(super) fn opt(&mut self) -> Result<Option<u64>, &'static str> {
        let present = self.flag()?;
        let value = self.u64()?;
        match (present, value) {
            (true, value) => Ok(Some(value)),
            (false, 0) => Ok(None),
            (false, _) => Err("record"),
        }
    }

    pub(super) fn done(&self) -> Result<(), &'static str> {
        (self.at == self.bytes.len()).then_some(()).ok_or("record")
    }
}

/// One format 2 node. An unknown kind (17 and 18 included, until OMP idea 2),
/// a kind with the wrong role, a read whose fields do not fit its text, or an
/// unknown inbox answer is `record`.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn decode_node(payload: &[u8]) -> Result<SurfaceNode, &'static str> {
    let mut reader = JournalReader {
        bytes: payload,
        at: 0,
    };
    let fail = |_| "record";
    let role = match reader.byte().map_err(fail)? {
        1 => Role::System,
        2 => Role::User,
        3 => Role::Assistant,
        4 => Role::ToolResult,
        _ => return Err("record"),
    };
    let tag = reader.byte().map_err(fail)?;
    let mut text = String::new();
    let source = match tag {
        1 | 2 | 3 | 4 | 5 | 8 | 10 | 11 | 12 | 13 | 19 => {
            text = reader.text()?;
            match tag {
                1 => NodeSource::Head,
                2 => NodeSource::InHistory,
                3 => NodeSource::Message,
                4 => NodeSource::Snapshot,
                5 => NodeSource::Skill,
                8 => NodeSource::CompactionCheckpoint,
                10 => NodeSource::Todo,
                11 => NodeSource::PlanEntered,
                12 => NodeSource::PlanExitAsked,
                13 => NodeSource::Goal,
                _ => NodeSource::SystemLine,
            }
        }
        6 => NodeSource::TurnMarker,
        7 => NodeSource::StepMarker(reader.u64().map_err(fail)?),
        9 => {
            let resource = reader.text()?;
            let version = reader.u64().map_err(fail)?;
            let text_hash = reader.hash().map_err(fail)?;
            let has_revision = reader.flag().map_err(fail)?;
            let revision = reader.text()?;
            let has_window = reader.flag().map_err(fail)?;
            let first = reader.u64().map_err(fail)?;
            let count = reader.u64().map_err(fail)?;
            let cut = reader.flag().map_err(fail)?;
            text = reader.text()?;
            if !has_revision && !revision.is_empty() || !has_window && (first, count) != (0, 0) {
                return Err("record");
            }
            let row = Observation {
                resource,
                version,
                text_hash,
                revision: has_revision.then_some(revision),
                window: has_window.then_some((first, count)),
                cut,
            };
            if !observation_fits(&row, &text) {
                return Err("record");
            }
            NodeSource::Observation(row)
        }
        14 => NodeSource::Spill {
            resource: reader.text()?,
            version: reader.u64().map_err(fail)?,
        },
        15 => {
            NodeSource::Inbox(InboxAnswer::from_tag(reader.byte().map_err(fail)?).ok_or("record")?)
        }
        16 => NodeSource::Refused {
            reason: reader.text()?,
            what: reader.text()?,
        },
        _ => return Err("record"),
    };
    reader.done()?;
    if !role_fits(&source, role) {
        return Err("record");
    }
    Ok(SurfaceNode { role, text, source })
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn decode_step(payload: &[u8]) -> Result<Step, &'static str> {
    let mut reader = JournalReader {
        bytes: payload,
        at: 0,
    };
    let fail = |_| "record";
    let id = reader.u64().map_err(fail)?;
    let state = match reader.byte().map_err(fail)? {
        1 => StepState::Prepared,
        2 => StepState::NotStarted,
        3 => StepState::Denied,
        4 => StepState::Cancelled,
        5 => StepState::Dispatched,
        6 => StepState::SettlementUnknown,
        _ => return Err("record"),
    };
    let kind = match reader.byte().map_err(fail)? {
        1 => ProposalKind::Unspecified,
        2 => ProposalKind::Read,
        3 => ProposalKind::Edit,
        4 => ProposalKind::Run,
        5 => ProposalKind::Restore,
        6 => ProposalKind::Hosted,
        7 => ProposalKind::Child,
        8 => ProposalKind::Init,
        9 => ProposalKind::JournalAppend,
        _ => return Err("record"),
    };
    let resource = reader.text()?;
    let effect_id = reader.u64().map_err(fail)?;
    let has_result = reader.flag().map_err(fail)?;
    let old = reader.text()?;
    let new = reader.text()?;
    let count = reader.u32().map_err(fail)?;
    let mut argv = Vec::new();
    for _ in 0..count {
        argv.push(reader.text()?);
    }
    let parent_id = reader.opt().map_err(fail)?;
    let seat = reader.text()?;
    let seen_version = reader.opt().map_err(fail)?;
    let inbox = reader.text()?;
    // OMP idea 2's fields must be empty until it is built.
    let depth = reader.byte().map_err(fail)?;
    let budget = reader.take(1 + 4 + 8).map_err(fail)?;
    let requests_used = reader.u32().map_err(fail)?;
    let stop = reader.byte().map_err(fail)?;
    if depth != 0 || budget.iter().any(|byte| *byte != 0) || requests_used != 0 || stop != 0 {
        return Err("record");
    }
    reader.done()?;
    Ok(Step {
        id,
        state,
        kind,
        resource,
        grant: None,
        effect_id,
        has_result,
        old,
        new,
        argv,
        parent_id,
        seat,
        seen_version,
        inbox,
    })
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn decode_turn(payload: &[u8]) -> Result<Turn, &'static str> {
    let mut reader = JournalReader {
        bytes: payload,
        at: 0,
    };
    let id = reader.u64().map_err(|_| "record")?;
    let count = reader.u32().map_err(|_| "record")?;
    let mut steps = Vec::new();
    for _ in 0..count {
        steps.push(reader.u64().map_err(|_| "record")?);
    }
    reader.done()?;
    Ok(Turn { id, steps })
}

/// Decode format 2. The size, the format, and the whole hash chain are
/// checked before any record is read. Format 1 is refused with
/// `FORMAT_1_REASON`, any other format with `format version`. Returns the
/// journal, `prev_head`, and this version's head.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn decode_bytes(bytes: &[u8]) -> Result<(Journal, [u8; 32], [u8; 32]), &'static str> {
    if bytes.len() > JOURNAL_CAP {
        return Err("too large");
    }
    let mut reader = JournalReader { bytes, at: 0 };
    let start = reader.take(6)?;
    if &start[..4] != JOURNAL_MAGIC {
        return Err("not a journal");
    }
    if start[4..6] == 1_u16.to_le_bytes() {
        return Err(FORMAT_1_REASON);
    }
    if start[4..6] != JOURNAL_FORMAT.to_le_bytes() {
        return Err("format version");
    }
    reader.at = 0;
    let header = reader.take(JOURNAL_HEADER)?;
    let mut fields = JournalReader {
        bytes: &header[6..],
        at: 0,
    };
    let epoch = fields.u64()?;
    let compaction_open = fields.byte()?;
    let backup_flag = fields.byte()?;
    let backup_epoch = fields.u64()?;
    let pending_flag = fields.byte()?;
    // OMP idea 2's header fields must be empty until it is built.
    if fields
        .take(1 + 8 + 1 + 4 + 8 + 1)?
        .iter()
        .any(|byte| *byte != 0)
    {
        return Err("record");
    }
    let prev_head = fields.hash()?;
    let count = fields.u32()?;
    let mut link = sha256(header);
    let mut records = Vec::new();
    for _ in 0..count {
        let tag = reader.byte()?;
        let len = usize::try_from(reader.u32()?).map_err(|_| "truncated")?;
        let payload = reader.take(len)?;
        let stored = reader.hash()?;
        link = journal_link(&link, tag, payload).ok_or("record")?;
        if stored != link {
            return Err("hash");
        }
        records.push((tag, payload));
    }
    if reader.hash()? != link {
        return Err("hash");
    }
    if reader.at != bytes.len() {
        return Err("trailing bytes");
    }
    let flag = |value: u8| match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("record"),
    };
    let backup = flag(backup_flag)?;
    let pending = flag(pending_flag)?;
    if !backup && backup_epoch != 0 {
        return Err("record");
    }
    let mut journal = empty_journal();
    journal.epoch = epoch;
    journal.compaction_open = flag(compaction_open)?;
    let mut backup_nodes = Vec::new();
    let mut pending_nodes = Vec::new();
    let mut last_tag = 0;
    for (tag, payload) in records {
        if tag < last_tag {
            return Err("record");
        }
        last_tag = tag;
        match tag {
            1 => journal.events.push(decode_node(payload)?),
            2 => journal.markers.push(decode_node(payload)?),
            3 => journal.steps.push(decode_step(payload)?),
            4 => journal.turns.push(decode_turn(payload)?),
            5 if backup => backup_nodes.push(decode_node(payload)?),
            6 if pending => pending_nodes.push(decode_node(payload)?),
            _ => return Err("record"),
        }
    }
    journal.compact_backup = backup.then_some((backup_nodes, backup_epoch));
    journal.compact_pending = pending.then_some(pending_nodes);
    Ok((journal, prev_head, link))
}

/// Which stage refused a stored journal: the bytes (`decode_bytes`) or a
/// stored rule (`stored_paths_ok`).
#[cfg(any(test, target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug)]
pub(super) enum DecodeMiss {
    Bytes(&'static str),
    StoredRule(&'static str),
}

/// Lower-case hex of a digest. A summary step keeps its request digest in
/// `new`, so an answer can be matched to the history the request saw. It is
/// also the one hex spelling for a project digest and a skill CID.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn hex_digest(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// SHA-256 of the observed text. The empty digest is the known answer
/// `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`.
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) fn sha256(message: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state = [
        0x6a09e667_u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (message.len() as u64).saturating_mul(8);
    let mut data = message.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.chunks_exact(64) {
        let mut words = [0_u32; 64];
        for (index, bytes) in chunk.chunks_exact(4).enumerate() {
            let mut block = [0_u8; 4];
            block.copy_from_slice(bytes);
            words[index] = u32::from_be_bytes(block);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(s0.wrapping_add(majority));
        }
        for (slot, value) in [a, b, c, d, e, f, g, h].into_iter().enumerate() {
            state[slot] = state[slot].wrapping_add(value);
        }
    }
    let mut digest = [0_u8; 32];
    for (index, value) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    digest
}
