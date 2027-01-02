/* Pure workspace transition. Storage keeps complete records; context/UI limits
   belong to their consumers. Provider run and request IDs remain unchanged. */

import "./words.js";
export const cloneWorkspace = value => value === undefined ? undefined : JSON.parse(JSON.stringify(value));
const object = value => value !== null && typeof value === "object" && !Array.isArray(value);
const list = value => Array.isArray(value) ? value : [];
const own = (value, key) => Object.prototype.hasOwnProperty.call(value, key);

function stable(value) {
  if (value === undefined) return "undefined";
  if (Array.isArray(value)) return `[${value.map(stable).join(",")}]`;
  if (object(value)) return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${stable(value[key])}`).join(",")}}`;
  return JSON.stringify(value);
}

const equal = (a, b) => stable(a) === stable(b);
const scopedId = (source, kind, id, occurrence = 0) => `${source}:${encodeURIComponent(JSON.stringify([kind, id, occurrence]))}`;

function importedTurn(turn, source) {
  if (!object(turn)) return cloneWorkspace(turn);
  const active = !turn.completedAt && ["pending", "queued", "submitted", "starting", "running", "streaming", "cancel_pending", "settlement_unknown"].includes(turn.state);
  return {
    ...cloneWorkspace(turn),
    actorCapsule: source === "assistant" ? "assistant" : "home-agent",
    ...(active ? { state: "settlement_unknown" } : {}),
  };
}

function indexIds(records, source, kind) {
  const first = new Map();
  const counts = new Map();
  const ids = records.map((record, index) => {
    const original = record?.id ?? index;
    const key = stable(original);
    const occurrence = counts.get(key) || 0;
    counts.set(key, occurrence + 1);
    const id = scopedId(source, kind, original, occurrence);
    if (!first.has(original)) first.set(original, id);
    return id;
  });
  return { ids, resolve: id => first.get(id) ?? scopedId(source, kind, id) };
}

function importSource(source, raw) {
  const doc = source === "homeAgent" ? raw.document : raw;
  if (!object(doc)) throw new TypeError(say.english("assistant.invalid_source_workspace_document", { source }));
  const sessions = list(doc.sessions);
  const projects = list(doc.projects);
  const sessionIds = indexIds(sessions, source, "session");
  const projectIds = indexIds(projects, source, "project");
  const imported = sessions.map((record, index) => {
    const session = cloneWorkspace(record);
    const messages = list(session.messages);
    const messageIds = indexIds(messages, `${source}/session/${index}`, "message");
    return {
      ...session,
      id: sessionIds.ids[index],
      title: session.title ?? say("assistant.imported_conversation"),
      group: session.group ?? "Earlier",
      mode: session.mode ?? "chat",
      ...(session.projectId != null ? { projectId: projectIds.resolve(session.projectId) } : {}),
      ...(session.forkedFrom != null ? { forkedFrom: sessionIds.resolve(session.forkedFrom) } : {}),
      ...(session.branchId != null ? { branchId: scopedId(source, "branch", session.branchId) } : {}),
      legacyOrigin: { source, id: cloneWorkspace(session.id) },
      ...(own(session, "lastTurn") ? { lastTurn: importedTurn(session.lastTurn, source) } : {}),
      messages: messages.map((original, messageIndex) => {
        const message = cloneWorkspace(original);
        return {
          ...message,
          id: messageIds.ids[messageIndex],
          role: message.role === "assistant" ? "agent" : message.role,
          text: message.text ?? message.content ?? message.summary ?? "",
          ...(message.parentId != null ? { parentId: messageIds.resolve(message.parentId) } : {}),
          ...(message.branchId != null ? { branchId: scopedId(source, "branch", message.branchId) } : {}),
          legacyOrigin: { source, id: cloneWorkspace(message.id), role: message.role },
          ...(own(message, "turn") ? { turn: importedTurn(message.turn, source) } : {}),
        };
      }),
    };
  });
  const drafts = [];
  if (typeof doc.draft === "string" && doc.draft.length) drafts.push(["draft", { text: doc.draft, parts: [] }]);
  if (object(doc.composerDraft) && (doc.composerDraft.text || list(doc.composerDraft.parts).length)) {
    drafts.push(["composerDraft", cloneWorkspace(doc.composerDraft)]);
  }
  if (typeof doc.studioDraft === "string" && doc.studioDraft.length) drafts.push(["studioDraft", { text: doc.studioDraft, parts: [] }]);
  for (const [field, draft] of drafts) {
    imported.push({
      id: scopedId(source, "draft", field),
      title: (source === "assistant" ? (field === "studioDraft" ? say("assistant.assistant_saved_studio_draft") : say("assistant.assistant_saved_draft")) : (source === "homeAgent" ? (field === "studioDraft" ? say("assistant.home_agent_saved_studio_draft") : say("assistant.home_agent_saved_draft")) : (field === "studioDraft" ? say("assistant.home_saved_studio_draft") : say("assistant.home_saved_draft")))),
      group: "Earlier", mode: field === "studioDraft" ? "studio" : "chat", pinned: true, archived: false,
      composerDraft: cloneWorkspace(draft),
      ...(field === "studioDraft" ? { studio: { studioDraft: draft.text } } : {}),
      legacyOrigin: { source, field },
      // This is a visible draft, never a submitted user message or model run.
      messages: [],
    });
  }
  return {
    document: cloneWorkspace(doc),
    sessions: imported,
    projects: projects.map((project, index) => ({ ...cloneWorkspace(project), id: projectIds.ids[index], legacyOrigin: { source, id: cloneWorkspace(project.id) } })),
    activeSessionId: doc.activeSessionId != null ? sessionIds.resolve(doc.activeSessionId) : imported[0]?.id,
    selection: source === "assistant"
      ? { liveOfferId: doc.selected_offer_id ?? "", selectedModelCid: doc.selected_model_cid ?? null }
      : { liveOfferId: doc.liveOfferId ?? "", selectedModelCid: doc.selectedModelCid ?? null },
  };
}

/** Accept the server's exact `legacy` object. Existing import markers make
 * repeat imports a no-op, including when a legacy source changes later.
 * Root renders session.composerDraft as an editable draft on selecting that entry.
 * legacyImports retains each complete original envelope and all unknown fields. */
export function migrateLegacyWorkspaces(legacy = {}, canonicalDocument = {}) {
  const result = cloneWorkspace(canonicalDocument);
  if (!object(result)) throw new TypeError(say.english("assistant.canonical_workspace_must_be_an_object"));
  result.v ??= 1;
  result.sessions = list(result.sessions);
  result.projects = list(result.projects);
  result.legacyImports = object(result.legacyImports) ? result.legacyImports : {};
  const existingIds = new Set([...result.sessions, ...result.projects].map(record => record.id));
  // The current Home Agent workspace supplies the active view; every other selection
  // remains in its source snapshot instead of silently replacing that choice.
  for (const source of ["homeAgent", "assistant", "homeSessionAgent"]) {
    const raw = legacy[source];
    if (raw == null || own(result.legacyImports, source)) continue;
    const imported = importSource(source, raw);
    for (const record of [...imported.sessions, ...imported.projects]) {
      if (existingIds.has(record.id)) throw new Error(say.english("assistant.imported_id_already_exists_id", { id: record.id }));
      existingIds.add(record.id);
    }
    if (Object.keys(result.legacyImports).length === 0 && !canonicalDocument.sessions?.length) {
      // Keep all top-level fields, including future metadata; install remapped
      // collection/selection fields below instead of passing through a serializer.
      for (const [key, value] of Object.entries(imported.document)) {
        if (!["sessions", "projects", "activeSessionId", "legacyImports"].includes(key) && !own(result, key)) {
          Object.defineProperty(result, key, { value: cloneWorkspace(value), enumerable: true, writable: true, configurable: true });
        }
      }
      result.activeSessionId ??= imported.activeSessionId;
      Object.assign(result, imported.selection);
    }
    result.sessions.push(...imported.sessions);
    result.projects.push(...imported.projects);
    result.legacyImports[source] = { snapshot: cloneWorkspace(raw), selection: imported.selection };
  }
  return result;
}

// A stable content label, not an integrity or authority primitive. Collision
// checks below compare complete records before reusing any generated ID.
function label(value) {
  let hash = 2166136261;
  for (const character of stable(value)) hash = Math.imul(hash ^ character.codePointAt(0), 16777619) >>> 0;
  return hash.toString(16).padStart(8, "0");
}

/* Two turns, or two runs of Studio, are two things: one made of both would be
   none of them. */
const different = (one, two) => ["turnId", "createRequestId"].some(key => one[key] && two[key] && one[key] !== two[key]);

function mergeValue(base, local, remote, path, conflicts) {
  if (equal(local, remote) || equal(remote, base)) return cloneWorkspace(local);
  if (equal(local, base)) return cloneWorkspace(remote);
  // A field that one window has emptied, as by sending, holds nothing to keep.
  if (["composerDraft", "chatComposerDraft"].includes(path.at(-1))) {
    const empty = [local, remote].map(draft => object(draft) && !draft.text && !list(draft.parts).length);
    if (empty.includes(true)) return cloneWorkspace(empty[0] ? remote : local);
  }
  if (object(local) && object(remote) && (object(base) || base === undefined) && !different(local, remote)) {
    const merged = {};
    for (const key of new Set([...Object.keys(base || {}), ...Object.keys(local), ...Object.keys(remote)])) {
      const value = mergeValue(base?.[key], local[key], remote[key], [...path, key], conflicts);
      if (value !== undefined) Object.defineProperty(merged, key, { value, enumerable: true, writable: true, configurable: true });
    }
    return merged;
  }
  conflicts.push({ path, base: cloneWorkspace(base), local: cloneWorkspace(local), remote: cloneWorkspace(remote),
    localPresent: local !== undefined, remotePresent: remote !== undefined });
  return cloneWorkspace(local);
}

function appendDistinct(records, record, identity) {
  identity = cloneWorkspace(identity);
  const prefix = `recovered:${label(identity)}`;
  let id = prefix;
  let suffix = 0;
  for (;;) {
    const existing = records.find(item => item.id === id);
    if (!existing) { records.push({ ...record, id }); return id; }
    if (equal(existing.recoveryIdentity, identity)) return id;
    id = `${prefix}:${++suffix}`;
  }
}

/* Whether a chat only went on from what `earlier` holds. Its last answer can have
   been open then, and have more words now. */
function wentOn(earlier, later) {
  const [old, now] = [list(earlier?.messages), list(later.messages)];
  const reply = old.at(-1)?.role === "agent" ? old.at(-1) : null;
  const before = reply ? old.slice(0, -1) : old;
  if (!before.every((message, index) => equal(message, now[index]))) return false;
  const answer = now[before.length];
  return !reply || equal(reply, answer) || (answer?.role === "agent" && (reply.partial || reply.text === answer.text)
    && String(answer.text).startsWith(String(reply.text)));
}

/* Two windows can write down the same answer: both read it, or one was left
   before its end. That is one answer and no conflict; the one with more of it
   stays. Null: the two did different things. */
function sameAnswer(base, local, remote) {
  if (!local || !remote || !wentOn(base, local) || !wentOn(base, remote)) return null;
  const ahead = [wentOn(remote, local), wentOn(local, remote)];
  if (!ahead.includes(true)) return null;
  if (ahead[0] && ahead[1] && local.lastTurn?.turnId !== remote.lastTurn?.turnId) return null;
  const ended = session => Boolean(session.lastTurn?.completedAt) && !list(session.messages).at(-1)?.partial;
  const further = !ahead[1] || (ahead[0] && ended(local) && !ended(remote)) ? local : remote;
  // A question that only the other one asked has an answer of its own to come.
  const known = [base?.lastTurn, further.lastTurn, ...list(further.messages).map(message => message.turn)].map(turn => turn?.turnId);
  if (!known.includes((further === local ? remote : local).lastTurn?.turnId)) return null;
  const { messages, lastTurn } = further;
  const updatedAt = Math.max(local.updatedAt || 0, remote.updatedAt || 0) || undefined;
  return [local, remote].map(session => ({ ...session, messages, lastTurn, updatedAt }));
}

function mergeRecords(kind, base, local, remote, conflicts) {
  const maps = [base, local, remote].map(records => new Map(list(records).map(record => [record.id, record])));
  for (let i = 0; i < maps.length; i++) {
    if (maps[i].size !== list([base, local, remote][i]).length) throw new Error(say.english("assistant.duplicate_kind_ids", { kind }));
  }
  const [b, l, r] = maps;
  const records = [];
  const forks = [];
  for (const id of new Set([...l.keys(), ...r.keys(), ...b.keys()])) {
    const disputed = [];
    const [mine, theirs] = (kind === "sessions" && sameAnswer(b.get(id), l.get(id), r.get(id))) || [l.get(id), r.get(id)];
    const merged = mergeValue(b.get(id), mine, theirs, [kind, id], disputed);
    if (!disputed.length) {
      if (merged !== undefined) records.push(merged);
      continue;
    }
    conflicts.push(...disputed);
    // Keep the remote identity as saved, and the complete local version as a
    // visible recovery copy. A delete/edit conflict keeps the edited survivor.
    if (r.has(id)) records.push(cloneWorkspace(r.get(id)));
    if (l.has(id)) forks.push({ record: cloneWorkspace(l.get(id)), identity: { kind, id, local: l.get(id), remote: r.get(id) } });
  }
  for (const { record, identity } of forks) {
    const recovery = { ...record, title: say("assistant.title_recovered_changes", { title: record.title || say("assistant.untitled") }), recoveryIdentity: cloneWorkspace(identity) };
    if (kind === "sessions") {
      recovery.archived = false; recovery.projectId = null; recovery.forkedFrom = record.id;
      if (object(recovery.lastTurn)) recovery.lastTurn = { ...recovery.lastTurn, attachmentAllowed: false };
    }
    appendDistinct(records, recovery, identity);
  }
  return records;
}

/** Three-way save recovery. Disjoint fields merge. Session/project conflicts
 * retain complete variants; other conflicts also get visible recovery entries.
 * Caller must show the conflict notice and let users review recovered copies.
 * No provider operation is issued and no run/request identity is rewritten. */
export function mergeWorkspaceDocuments(base = {}, local = {}, remote = {}) {
  const conflicts = [];
  // Each window keeps the chat it has open.
  if (own(local, "activeSessionId")) remote = { ...remote, activeSessionId: local.activeSessionId };
  // Every answer adds one entry of usage and none is changed, so two lists join.
  const joinUsage = [local.usageTurns, remote.usageTurns].every(Array.isArray);
  const apart = ["sessions", "projects", ...(joinUsage ? ["usageTurns"] : [])];
  const withoutRecords = doc => Object.fromEntries(Object.entries(doc).filter(([key]) => !apart.includes(key)));
  const document = mergeValue(withoutRecords(base), withoutRecords(local), withoutRecords(remote), [], conflicts);
  if (joinUsage) {
    const key = turn => turn?.run ?? stable(turn);
    const here = new Set(local.usageTurns.map(key));
    document.usageTurns = cloneWorkspace([...local.usageTurns, ...remote.usageTurns.filter(turn => !here.has(key(turn)))]
      .sort((a, b) => (a?.at || 0) - (b?.at || 0)));
  }
  const fieldConflicts = conflicts.slice();
  document.sessions = mergeRecords("sessions", base.sessions, local.sessions, remote.sessions, conflicts);
  document.projects = mergeRecords("projects", base.projects, local.projects, remote.projects, conflicts);
  for (const conflict of fieldConflicts) {
    const identity = { kind: "workspace-field", ...conflict };
    appendDistinct(document.sessions, {
      title: say("assistant.recovered_changes_path", { path: conflict.path.join(" / ") }), group: "Today", archived: false, pinned: true,
      mode: "chat", recoveryIdentity: cloneWorkspace(identity),
      ...(conflict.path[0] === "composerDraft" && object(remote.composerDraft)
        ? { composerDraft: cloneWorkspace(remote.composerDraft) } : {}),
      messages: [{ id: `recovery-note:${label(identity)}`, role: "system", text: JSON.stringify(conflict, null, 2) }],
    }, identity);
  }
  // Keep the local composer attached to its complete local conversation after
  // a conflict, rather than stamping that draft onto the remote variant.
  const activeRecovery = document.sessions.find(session => session.recoveryIdentity?.kind === "sessions" &&
    session.recoveryIdentity.id === local.activeSessionId);
  if (activeRecovery) {
    document.activeSessionId = activeRecovery.id;
  } else if (!document.sessions.some(session => session.id === document.activeSessionId)) {
    const next = document.sessions[0];
    document.activeSessionId = next?.id ?? null;
    // The words in the field were the draft of the chat that is gone.
    if (next && list(local.sessions).some(session => session.id === local.activeSessionId)) {
      document.composerDraft = cloneWorkspace(next.composerDraft) ?? { text: "", parts: [] };
    }
  }
  return { document, conflicts, requiresReview: conflicts.length > 0 };
}

/** The document in the words that Home gets, field by field and chat by chat. */
export function workspaceParts({ sessions = [], ...fields }) {
  return { sessions: sessions.map(chat => [chat.id, JSON.stringify(chat)]),
    fields: new Map(Object.entries(fields).map(([name, value]) => [name, JSON.stringify(value)])) };
}

/** A save without what Home has already: `kept` names the fields that stay, and
 * [first, last] stands for the saved chats from one id to the other. */
export function workspaceChanges(document, parts, saved) {
  const kept = [...parts.fields].filter(([name, text]) => saved.fields.get(name) === text).map(([name]) => name);
  const places = new Map(saved.sessions.map(([id, text], place) => [id, { place, text }]));
  const sessions = [];
  let next = -1;
  parts.sessions.forEach(([id, text], index) => {
    const before = places.get(id);
    if (before?.text !== text) { sessions.push(document.sessions[index]); next = -1; return; }
    if (before.place === next) sessions.at(-1)[1] = id;
    else sessions.push([id, id]);
    next = before.place + 1;
  });
  return { kept, document: { ...Object.fromEntries(Object.entries(document).filter(([name]) => !kept.includes(name))), sessions } };
}
