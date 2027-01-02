import assert from "node:assert/strict";
import test from "node:test";
import { savedDocument } from "./lib/assistant-workspace-save.mjs";

/* Assistant saves all chats as one document with a size limit. Before the limit
   it warns and names the largest chats; at the limit it says what frees room. */
globalThis.CustomEvent ??= class CustomEvent extends Event {
  constructor(type, options = {}) { super(type, options); this.detail = options.detail ?? null; }
};
globalThis.window = Object.assign(new EventTarget(), {
  location: { href: "http://home.invalid/apps/assistant/", hash: "#home_token=fixture" }, setTimeout, clearTimeout,
});
const MAX_BYTES = 8 * 1024 * 1024;
/** Each save as it was sent. `older`: Home does not know a save that names what stays. */
const sent = [];
let older = false;
let stored = { schema: "elastos.assistant.workspace/v2", revision: 1, document: { v: 1, sessions: [] } };
globalThis.fetch = async (_url, init) => {
  const answer = (status, body) => ({ ok: status === 200, status, statusText: "", json: async () => body, text: async () => String(body) });
  if (init.method === "GET") return answer(200, structuredClone(stored));
  const put = JSON.parse(init.body);
  sent.push({ bytes: init.body.length, put });
  if (older && put.kept) return answer(422, "unknown field `kept`");
  if (put.if_revision !== stored.revision) return answer(409, "conflict");
  const next = { schema: put.schema, revision: put.if_revision + 1, document: savedDocument(put, stored.document) };
  if (Buffer.byteLength(JSON.stringify(next, null, 2)) > MAX_BYTES) return answer(413, "All chats together are larger than Assistant can save.");
  stored = next;
  return answer(200, structuredClone(stored));
};
const host = await import("../scripts/fixtures/former-pages/assistant/browser/harness-host.js");
let shown = null;
window.addEventListener("assistant:workspace-save", event => { shown = event.detail.error; });
const chat = (title, bytes) => ({ id: title, title, messages: [{ role: "user", text: "x".repeat(bytes) }] });
let sessions = [chat("Small", 100)];
host.bindAgentWorkspaceSnapshot(() => ({ v: 1, sessions }));

test("a full Assistant says that a deleted chat frees room, and saves after one is deleted", async () => {
  await host.loadAgentWorkspace();
  await host.persistAgentWorkspaceNow();
  assert.equal(shown, null, "a small workspace says nothing about room");

  sessions = [chat("Small", 100), chat("Long story", 5_000_000), chat("Travel", 3_380_000)];
  await host.persistAgentWorkspaceNow();
  assert.equal(host.workspaceSaveError(), null, "just below the limit it is still saved");
  assert.equal(stored.document.sessions.length, 3);
  assert.match(shown, /Your chats use 8\.\d MB of 8\.4 MB/);
  assert.match(shown, /Largest: “Long story” \(5\.0 MB\), “Travel” \(3\.4 MB\), “Small”/);

  sessions[0].messages.push({ role: "user", text: "y".repeat(20_000) });
  await host.persistAgentWorkspaceNow();
  assert.equal(stored.document.sessions[0].messages.length, 1, "the full document was refused");
  assert.match(host.workspaceSaveError(), /not saved: all chats together are larger than/);
  assert.match(shown, /Delete a chat you no longer need\. Export keeps a copy of it; Archive frees no room\. Largest: “Long story”/);

  sessions = sessions.filter(({ title }) => title !== "Long story");
  await host.persistAgentWorkspaceNow();
  assert.equal(host.workspaceSaveError(), null);
  assert.equal(shown, null, "the notice goes away");
  assert.equal(stored.document.sessions[0].messages.length, 2, "the message that waited is saved");
});

test("a changed word sends the chat it stands in, and Home keeps all chats as they are here", async () => {
  const names = Array.from({ length: 40 }, (_, number) => `chat-${number}`);
  sessions = names.map(name => chat(name, 5_000));
  await host.persistAgentWorkspaceNow();
  const now = () => JSON.parse(JSON.stringify({ v: 1, sessions }));
  assert.deepEqual(stored.document, now());
  const save = async label => {
    sent.length = 0;
    await host.persistAgentWorkspaceNow();
    assert.equal(host.workspaceSaveError(), null, label);
    assert.deepEqual(stored.document, now(), label);
    return sent.reduce((sum, { bytes }) => sum + bytes, 0);
  };
  sessions[7].messages[0].text += "!";
  assert.ok(await save("one word") < 6_000);
  assert.deepEqual(sent[0].put.document.sessions.map(entry => Array.isArray(entry) ? entry : entry.id),
    [["chat-0", "chat-6"], "chat-7", ["chat-8", "chat-39"]]);
  sessions = [chat("new", 10), ...sessions.slice(20), ...sessions.slice(0, 3), sessions[10]];
  assert.ok(await save("a new chat, another order and chats that are gone") < 1_000);
  sessions = sessions.toReversed();
  assert.ok(await save("the other way round") < 2_000);

  // Another window saved meanwhile. What this one knows of Home is old, so the next save names nothing.
  host.bindWorkspaceApply(document => { ({ sessions } = document); return true; });
  stored = { ...structuredClone(stored), revision: stored.revision + 1 };
  stored.document.sessions.push(chat("other window", 10));
  sessions[0].messages[0].text += "?";
  await host.persistAgentWorkspaceNow();
  await save("after the other window");
  assert.equal(sent.at(-1).put.kept, undefined);
  assert.ok(sessions.some(({ id }) => id === "other window"));

  // Home went back to an older release while this page stayed open.
  older = true;
  sessions[1].messages[0].text += "!";
  assert.ok(await save("an older Home") > 100_000);
  assert.deepEqual(sent.map(({ put }) => Boolean(put.kept)), [true, false]);
  older = false;
  sessions = [chat("small", 10)];
  await save("few chats");
  assert.equal(sent[0].put.kept, undefined, "a short document is sent whole");
});
