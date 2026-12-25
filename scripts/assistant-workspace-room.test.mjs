import assert from "node:assert/strict";
import test from "node:test";

/* Assistant saves all chats as one document with a size limit. Before the limit
   it warns and names the largest chats; at the limit it says what frees room. */
globalThis.CustomEvent ??= class CustomEvent extends Event {
  constructor(type, options = {}) { super(type, options); this.detail = options.detail ?? null; }
};
globalThis.window = Object.assign(new EventTarget(), {
  location: { href: "http://home.invalid/apps/assistant/", hash: "#home_token=fixture" }, setTimeout, clearTimeout,
});
const MAX_BYTES = 8 * 1024 * 1024;
let stored = { schema: "elastos.assistant.workspace/v2", revision: 1, document: { v: 1, sessions: [] } };
globalThis.fetch = async (_url, init) => {
  const answer = (status, body) => ({ ok: status === 200, status, statusText: "", json: async () => body, text: async () => String(body) });
  if (init.method === "GET") return answer(200, structuredClone(stored));
  const { schema, if_revision, document } = JSON.parse(init.body);
  const next = { schema, revision: if_revision + 1, document };
  if (Buffer.byteLength(JSON.stringify(next, null, 2)) > MAX_BYTES) return answer(413, "All chats together are larger than Assistant can save.");
  stored = next;
  return answer(200, structuredClone(stored));
};
const host = await import("../capsules/assistant/browser/harness-host.js");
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
