import test from "node:test";
import assert from "node:assert/strict";
import { migrateLegacyWorkspaces, mergeWorkspaceDocuments } from "../scripts/fixtures/former-pages/assistant/browser/workspace-transition.js";

const cid = `bafybei${"a".repeat(52)}`;
function legacyFixture() {
  const text = "界".repeat(2730) + "ab"; // Exactly 8192 UTF-8 bytes.
  const assistant = { schema: "elastos.assistant.workspace/v1", revision: 4,
    selected_offer_id: "chosen", selected_model_cid: cid, draft: "Assistant draft",
    future: { secretToKeep: "unknown field" }, sessions: [{ id: "same", title: "A".repeat(160), mode: "build", pinned: true,
      messages: Array.from({ length: 64 }, (_, i) => ({ id: `m${i}`, role: ["user", "assistant", "system", "tool"][i % 4],
        content: text, run_id: `run-${i}`, futureMessage: i })) }] };
  const homeAgent = { schema: "elastos.home-agent.workspace/v1", revision: 8, document: {
    v: 1, activeSessionId: "same", liveOfferId: "chosen", selectedModelCid: cid,
    projects: [{ id: "project", title: "Project", extra: true }],
    composerDraft: { text: "Home Agent draft", parts: [{ id: "attachment", text, uri: "localhost://Users/user/notes", authority: "untrusted_content", extra: "retain" }] },
    sessions: [{ id: "same", projectId: "project", title: "Home Agent chat", archived: true, branchId: "branch", messages: [
      { id: "m", branchId: "branch", role: "user", text, parts: [{ uri: "localhost://notes", text, extra: true }] },
      { id: "m2", parentId: "m", branchId: "branch", role: "grant", summary: "Pending", args: { exact: true }, requestId: "original-grant-request" },
    ], lastTurn: { providerRunId: "original-run", createRequestId: "original-request", turnId: "turn", state: "settlement_unknown" } }],
  } };
  const homeSessionAgent = { v: 1, activeSessionId: "same", workbenchTab: "plan", plan: "Legacy plan", toolMode: "ask",
    projects: [{ id: "project", title: "Legacy project" }], composerDraft: { text: "Old Home draft", parts: [] },
    sessions: [{ id: "same", title: "Legacy chat", projectId: "project", forkedFrom: "parent", messages: [{ id: "m", role: "agent", text: "Earlier" }] }] };
  return { assistant, homeAgent, homeSessionAgent };
}

test("imports all stores, full history, unknown fields and each draft without mutating originals", () => {
  const legacy = legacyFixture();
  const before = structuredClone(legacy);
  const doc = migrateLegacyWorkspaces(legacy);
  assert.deepEqual(legacy, before);
  for (const source of Object.keys(legacy)) assert.deepEqual(doc.legacyImports[source].snapshot, legacy[source]);
  const assistant = doc.sessions.find(s => s.legacyOrigin.source === "assistant" && s.legacyOrigin.id === "same");
  assert.equal(assistant.messages.length, 64);
  assert.equal(Buffer.byteLength(assistant.messages[0].text), 8192);
  assert.equal(assistant.title.length, 160);
  assert.equal(assistant.messages[1].role, "agent");
  assert.equal(assistant.messages[1].legacyOrigin.role, "assistant");
  assert.equal(assistant.messages[2].role, "system");
  assert.equal(assistant.messages[3].role, "tool");
  assert.equal(assistant.messages[63].run_id, "run-63");
  assert.equal(assistant.messages[63].futureMessage, 63);
  const homeAgentSession = doc.sessions.find(s => s.legacyOrigin.source === "homeAgent" && s.legacyOrigin.id === "same");
  assert.equal(homeAgentSession.archived, true);
  assert.equal(homeAgentSession.messages[1].role, "grant");
  assert.equal(homeAgentSession.messages[1].requestId, "original-grant-request");
  assert.deepEqual(homeAgentSession.lastTurn, { ...legacy.homeAgent.document.sessions[0].lastTurn, actorCapsule: "home-agent" });
  assert.equal(homeAgentSession.messages[1].parentId, homeAgentSession.messages[0].id);
  assert.equal(homeAgentSession.messages[1].branchId, homeAgentSession.branchId);
  assert.equal(doc.projects.find(p => p.id === homeAgentSession.projectId).extra, true);
  assert.equal(new Set(doc.sessions.map(s => s.id)).size, doc.sessions.length);
  assert.equal(new Set(doc.projects.map(p => p.id)).size, doc.projects.length);
  const drafts = doc.sessions.filter(s => s.composerDraft);
  assert.deepEqual(drafts.map(s => s.composerDraft.text).sort(), ["Assistant draft", "Home Agent draft", "Old Home draft"].sort());
  assert.ok(drafts.every(s => !s.archived && s.pinned && !s.messages.length));
  assert.deepEqual(drafts.find(s => s.legacyOrigin.source === "homeAgent").composerDraft.parts, legacy.homeAgent.document.composerDraft.parts);
  assert.equal(doc.liveOfferId, "chosen");
  assert.equal(doc.selectedModelCid, cid);
});

test("repeat import is deterministic and does not restore deleted or edited imported work", () => {
  const legacy = legacyFixture();
  const doc = migrateLegacyWorkspaces(legacy);
  assert.deepEqual(migrateLegacyWorkspaces(legacy), doc);
  assert.deepEqual(migrateLegacyWorkspaces(legacy, doc), doc);
  doc.sessions.shift();
  doc.sessions[0].title = "Edited";
  const changedLegacy = structuredClone(legacy);
  changedLegacy.assistant.draft = "Changed elsewhere";
  assert.deepEqual(migrateLegacyWorkspaces(changedLegacy, doc), doc);
});

test("imported turns retain their original actor and exact provider identities", () => {
  const legacy = legacyFixture();
  const turn = { providerRunId: "old-run", createRequestId: "old-request", turnId: "old-turn", state: "streaming", custom: { kept: true } };
  for (const [source, doc] of [["assistant", legacy.assistant], ["homeAgent", legacy.homeAgent.document], ["homeSessionAgent", legacy.homeSessionAgent]]) {
    doc.sessions[0].lastTurn = structuredClone(turn);
    doc.sessions[0].messages[0].turn = structuredClone(turn);
  }
  const canonical = migrateLegacyWorkspaces(legacy);
  for (const source of Object.keys(legacy)) {
    const session = canonical.sessions.find(item => item.legacyOrigin.source === source && item.legacyOrigin.id === "same");
    const expected = { ...turn, state: "settlement_unknown", actorCapsule: source === "assistant" ? "assistant" : "home-agent" };
    assert.deepEqual(session.lastTurn, expected);
    assert.deepEqual(session.messages[0].turn, expected);
    assert.deepEqual(canonical.legacyImports[source].snapshot, legacy[source]);
  }
});

test("duplicate legacy IDs receive distinct deterministic IDs; providers keep exact identities", () => {
  const source = { v: 1, sessions: [
    { id: "duplicate", messages: [{ id: "m", role: "agent", text: "one", run_id: "run" }, { id: "m", role: "agent", text: "two" }] },
    { id: "duplicate", messages: [] },
  ] };
  const doc = migrateLegacyWorkspaces({ homeSessionAgent: source });
  assert.notEqual(doc.sessions[0].id, doc.sessions[1].id);
  assert.notEqual(doc.sessions[0].messages[0].id, doc.sessions[0].messages[1].id);
  assert.equal(doc.sessions[0].messages[0].run_id, "run");
});

test("source IDs preserve long and unusual identity without breaking quoted UI selectors", () => {
  const id = `quotes\"\\${"x".repeat(120)}\ud800`;
  const source = { v: 1, projects: [{ id, title: "Project" }], sessions: [{ id, projectId: id, messages: [] }] };
  const doc = migrateLegacyWorkspaces({ homeSessionAgent: source });
  assert.equal(doc.sessions[0].legacyOrigin.id, id);
  assert.equal(doc.sessions[0].projectId, doc.projects[0].id);
  assert.doesNotMatch(doc.projects[0].id, /["\\]/);
  assert.ok(doc.sessions[0].id.length > 120);
});

test("three-way merge retains disjoint session, nested setting, and new-record changes", () => {
  const base = { v: 1, settings: { a: 1, b: 2 }, sessions: [{ id: "s", title: "Old", pinned: false, messages: [] }], projects: [] };
  const local = structuredClone(base), remote = structuredClone(base);
  local.settings.a = 3; local.sessions[0].title = "Local title";
  remote.settings.b = 4; remote.sessions[0].pinned = true; remote.sessions.push({ id: "remote", messages: [] });
  const result = mergeWorkspaceDocuments(base, local, remote);
  assert.equal(result.requiresReview, false);
  assert.deepEqual(result.document.settings, { a: 3, b: 4 });
  assert.equal(result.document.sessions[0].title, "Local title");
  assert.equal(result.document.sessions[0].pinned, true);
  assert.equal(result.document.sessions.length, 2);
  assert.equal(base.sessions[0].title, "Old");
});

test("same-session conflict keeps both complete histories in visible deterministic copies", () => {
  const base = { activeSessionId: "s", sessions: [{ id: "s", title: "Chat", messages: [{ id: "m", role: "agent", text: "base" }] }], projects: [] };
  const local = structuredClone(base), remote = structuredClone(base);
  local.sessions[0].messages.push({ id: "l", role: "user", text: "local" });
  local.sessions[0].lastTurn = { providerRunId: "keep-run", createRequestId: "keep-request" };
  remote.sessions[0].messages.push({ id: "r", role: "user", text: "remote" });
  const result = mergeWorkspaceDocuments(base, local, remote);
  assert.equal(result.requiresReview, true);
  assert.deepEqual(result.document.sessions.find(s => s.id === "s"), remote.sessions[0]);
  const recovered = result.document.sessions.find(s => s.id !== "s");
  assert.deepEqual(recovered.messages, local.sessions[0].messages);
  assert.deepEqual(recovered.lastTurn, { ...local.sessions[0].lastTurn, attachmentAllowed: false });
  assert.equal(result.document.activeSessionId, recovered.id);
  assert.equal(recovered.archived, false);
  assert.match(recovered.title, /recovered changes/);
  assert.deepEqual(mergeWorkspaceDocuments(base, local, remote), result);
  assert.deepEqual(mergeWorkspaceDocuments(base, result.document, remote).document, result.document);
});

test("one answer that two windows wrote down is one answer and no conflict", () => {
  const ask = { id: "q", role: "user", text: "Good night?" };
  const said = (id, text, partial) => ({ id, role: "agent", text, ...(partial ? { partial } : {}) });
  const chat = (messages, lastTurn, updatedAt) => ({ sessions: [{ id: "s", title: "Chat", messages, lastTurn: { turnId: "t1", ...lastTurn }, updatedAt }], projects: [] });
  const open = { state: "settlement_unknown", providerRunId: "run" }, done = at => ({ state: "completed", providerRunId: "run", completedAt: at });
  const base = chat([ask], { state: "streaming", providerRunId: "run" }, 1);
  const whole = chat([ask, said("a", "Boa noite.")], done(5), 5);
  const left = chat([ask, said("b", "Boa", true)], open, 6);
  const other = chat([ask, said("c", "Boa noite.")], done(7), 7);
  const later = chat([ask, said("a", "Boa noite."), { id: "q2", role: "user", text: "And in Danish?" }], { ...done(9), turnId: "t2" }, 9);
  for (const [name, one, two, wanted] of [
    ["left before its end", whole, left, whole], ["read to its end twice", whole, other, null],
    ["left, and the other went on", left, later, later], ["nothing of it yet", chat([ask], open, 8), whole, whole],
  ]) for (const [local, remote] of [[one, two], [two, one]]) {
    const result = mergeWorkspaceDocuments(base, local, remote);
    assert.deepEqual(result.conflicts, [], name);
    const { messages, lastTurn, updatedAt } = result.document.sessions[0];
    assert.equal(result.document.sessions.length, 1, name);
    const expected = (wanted ?? remote).sessions[0];
    assert.deepEqual([messages, lastTurn], [expected.messages, expected.lastTurn], name);
    assert.equal(updatedAt, Math.max(one.sessions[0].updatedAt, two.sessions[0].updatedAt), name);
  }
  // Different words, a message taken away or another question: both stay.
  for (const [name, start, local, remote] of [
    ["two answers", base, whole, chat([ask, said("d", "Guten Abend.")], done(6), 6)],
    ["another question", base, chat([ask, { id: "x", role: "user", text: "One" }], open, 2), chat([ask, { id: "y", role: "user", text: "Two" }], open, 3)],
    ["taken away", whole, chat([ask], done(5), 8), later],
  ]) {
    const result = mergeWorkspaceDocuments(start, local, remote);
    assert.ok(result.conflicts.length, name);
    assert.equal(result.document.sessions.length, 2, name);
  }
});

test("a question that another window asked again is not lost under an answer of this one", () => {
  const ask = { id: "q", role: "user", text: "Good night?" };
  const said = (text, more) => ({ id: "a", role: "agent", text, ...more });
  const turn = (id, state, completedAt) => ({ turnId: id, createRequestId: `ask:${id}`, providerRunId: `run:${id}`, state, ...(completedAt ? { completedAt } : {}) });
  const chat = (messages, lastTurn) => ({ sessions: [{ id: "s", title: "Chat", messages, lastTurn }], projects: [] });
  const whole = said("Boa noite."), part = said("Boa", { partial: true });
  for (const [name, start, answered, asked] of [
    ["both asked again", chat([ask], turn("1", "failed", 1)), chat([ask, whole], turn("3", "completed", 3)), chat([ask], turn("2", "streaming"))],
    ["its end is not known", chat([ask], turn("1", "failed", 1)), chat([ask, whole], turn("3", "completed", 3)), chat([ask], turn("2", "settlement_unknown"))],
    ["the first words are to be replaced", chat([ask, part], turn("1", "stopped", 1)), chat([ask, whole], turn("3", "completed", 3)),
      chat([ask, { ...part, replaced: true }], turn("2", "streaming"))],
    ["the first answer came after all", chat([ask], turn("1", "settlement_unknown")), chat([ask, whole], turn("1", "completed", 3)), chat([ask], turn("2", "settlement_unknown"))],
    ["neither has words", chat([ask], turn("1", "streaming")), chat([ask], turn("1", "completed", 3)), chat([ask], turn("2", "streaming"))],
  ]) for (const [local, remote] of [[answered, asked], [asked, answered]]) {
    const { document, conflicts } = mergeWorkspaceDocuments(start, local, remote);
    assert.ok(conflicts.length, name);
    // Each stays with its own words, and no turn has a part of the other one.
    const both = sessions => sessions.map(({ messages, lastTurn: { attachmentAllowed, ...lastTurn } }) => ({ messages, lastTurn }));
    assert.deepEqual(both(document.sessions), both([...remote.sessions, ...local.sessions]), name);
  }
});

test("two runs of Studio do not mix", () => {
  const run = (id, more) => ({ createRequestId: `ask:${id}`, runId: `run:${id}`, status: "running", terminal: false, output: null, ...more });
  const doc = activeRun => ({ sessions: [{ id: "s", title: "Studio", mode: "studio", messages: [], studio: { activeRun } }], projects: [] });
  const ended = run("1", { status: "completed", terminal: true, output: { uri: "first" } });
  for (const next of [run("2"), run("2", { runId: "" })]) for (const [local, remote] of [[ended, next], [next, ended]]) {
    const { document } = mergeWorkspaceDocuments(doc(run("1")), doc(local), doc(remote));
    assert.deepEqual(document.sessions.map(session => session.studio.activeRun), [remote, local]);
  }
});

test("delete/edit conflicts preserve edited history; uncontested deletion stays deleted", () => {
  const base = { sessions: [{ id: "s", title: "Chat", messages: [] }], projects: [] };
  const edited = structuredClone(base); edited.sessions[0].messages.push({ text: "Saved work" });
  const deleted = { sessions: [], projects: [] };
  assert.equal(mergeWorkspaceDocuments(base, deleted, edited).document.sessions[0].messages[0].text, "Saved work");
  assert.equal(mergeWorkspaceDocuments(base, edited, deleted).document.sessions[0].messages[0].text, "Saved work");
  assert.deepEqual(mergeWorkspaceDocuments(base, deleted, base).document.sessions, []);
});

test("conflicting workspace drafts retain both values and a visible recovery entry", () => {
  const base = { composerDraft: { text: "base", parts: [] }, sessions: [], projects: [] };
  const local = structuredClone(base), remote = structuredClone(base);
  local.composerDraft.text = "my unsaved draft";
  remote.composerDraft.text = "other saved draft";
  const result = mergeWorkspaceDocuments(base, local, remote);
  assert.equal(result.requiresReview, true);
  assert.equal(result.document.composerDraft.text, "my unsaved draft");
  assert.equal(result.conflicts[0].remote, "other saved draft");
  assert.match(result.document.sessions[0].messages[0].text, /other saved draft/);
  assert.deepEqual(result.document.sessions[0].composerDraft, remote.composerDraft);
  assert.equal(result.document.sessions[0].archived, false);
});

test("a draft that one window has sent takes nothing from what the other one wrote", () => {
  const draft = text => ({ text, parts: [] });
  const doc = text => ({ composerDraft: draft(text), projects: [], sessions: [{ id: "s", title: "Chat", messages: [], composerDraft: draft(text), chatComposerDraft: draft(text) }] });
  for (const [local, remote] of [["", "Mine"], ["Mine", ""]]) {
    const result = mergeWorkspaceDocuments(doc("Which colour?"), doc(local), doc(remote));
    assert.deepEqual(result.conflicts, []);
    assert.deepEqual({ ...result.document, activeSessionId: undefined }, { ...doc("Mine"), activeSessionId: undefined });
  }
});

test("the draft of a chat that another window has deleted does not go into the next chat", () => {
  const draft = text => ({ text, parts: [] });
  const chat = (id, text) => ({ id, title: id, messages: [{ id: `${id}-1`, role: "user", text: id }], composerDraft: draft(text) });
  const base = { activeSessionId: "gone", composerDraft: draft("For the first"), projects: [], sessions: [chat("gone", "For the first"), chat("next", "For the second")] };
  const remote = { ...structuredClone(base), activeSessionId: "next", sessions: [chat("next", "For the second")] };
  const { document, conflicts } = mergeWorkspaceDocuments(base, structuredClone(base), remote);
  assert.deepEqual(conflicts, []);
  assert.equal(document.activeSessionId, "next");
  assert.deepEqual(document.composerDraft, draft("For the second"));
  // What was typed since keeps the chat.
  const typed = { ...structuredClone(base), composerDraft: draft("More"), sessions: [chat("gone", "More"), chat("next", "For the second")] };
  const kept = mergeWorkspaceDocuments(base, typed, remote).document;
  assert.equal(kept.sessions.find(session => session.id === kept.activeSessionId).recoveryIdentity.id, "gone");
  assert.deepEqual(kept.composerDraft, draft("More"));
});

test("answers in two windows join their usage without a recovery entry", () => {
  const turn = (at, tokens) => ({ at, day: "2026-12-24", tokens, model: "Local model" });
  const chat = id => ({ id, title: id, messages: [{ id: `${id}-1`, role: "agent", text: "Hello" }] });
  const base = { usageTurns: [turn(1, 10)], sessions: [], projects: [] };
  const local = { ...structuredClone(base), usageTurns: [turn(1, 10), turn(3, 30)], sessions: [chat("computer")] };
  const remote = { ...structuredClone(base), usageTurns: [turn(1, 10), turn(2, 20)], sessions: [chat("phone")] };
  const result = mergeWorkspaceDocuments(base, local, remote);
  assert.deepEqual(result.conflicts, []);
  assert.deepEqual(result.document.sessions.map(session => session.id).sort(), ["computer", "phone"]);
  assert.deepEqual(result.document.usageTurns.map(entry => entry.at), [1, 2, 3], "every entry stays, once");
  assert.deepEqual(mergeWorkspaceDocuments(remote, result.document, remote).document, result.document, "joining again changes nothing");
  // An answer that both windows read counts once.
  const read = (at) => ({ usageTurns: [turn(1, 10), { ...turn(at, 30), run: "run:1" }] });
  assert.deepEqual(mergeWorkspaceDocuments(base, read(4), read(5)).document.usageTurns.map(entry => entry.at), [1, 4]);
  // A list that only one window has, or that is no list, is treated as before.
  assert.deepEqual(mergeWorkspaceDocuments({}, { usageTurns: [turn(1, 10)] }, {}).document.usageTurns, [turn(1, 10)]);
  assert.equal(mergeWorkspaceDocuments({}, { usageTurns: "a" }, { usageTurns: "b" }).conflicts.length, 1);
});

test("duplicate canonical record IDs fail explicitly instead of silently dropping a record", () => {
  assert.throws(() => mergeWorkspaceDocuments({}, { sessions: [{ id: "same" }, { id: "same" }] }, {}), /Duplicate sessions IDs/);
});
