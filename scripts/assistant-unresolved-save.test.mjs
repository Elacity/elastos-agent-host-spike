// An unresolved model choice still lets Assistant save later chats.
import assert from "node:assert/strict";
import test from "node:test";

globalThis.CustomEvent ??= class CustomEvent extends Event {
  constructor(type, options = {}) {
    super(type, options);
    this.detail = options.detail ?? null;
  }
};
globalThis.window = Object.assign(new EventTarget(), {
  location: { href: "http://home.invalid/apps/assistant/", hash: "#home_token=fixture" },
  setTimeout, clearTimeout, setInterval, clearInterval,
});

const live = await import("../scripts/fixtures/former-pages/assistant/browser/agent-live.js");
const workspace = await import("../scripts/fixtures/former-pages/assistant/browser/agent-workspace.js");

test("an unresolved model selection still saves the workspace", () => {
  const cid = `bafybei${"a".repeat(52)}`;
  let hydrated = true;
  let sessions = [{ id: "chat-1", title: "Chat", messages: [{ id: "m1", role: "user", text: "Hello" }] }];
  workspace.bindAgentWorkspaceStore({
    getSessions: () => sessions,
    setSessions(next) { sessions = next; },
    getActiveSessionId: () => "chat-1",
    setActiveSessionId() {},
    getSessionMode: () => "chat",
    setSessionMode() {},
    getComposerDraft: () => ({ text: "Later chat", parts: [] }),
    applyComposerDraft() {},
    getWorkspaceHydrated: () => hydrated,
    setWorkspaceHydrated: (value) => { hydrated = value; },
    getSystemPrompt: () => "",
    getAgentNotes: () => "",
    getMaxTokens: () => 1024,
    getReasoningEffort: () => "medium",
    getReasoningVisible: () => false,
    setReasoningVisible() {},
  });
  live.selectLiveOffer("", cid);
  const saved = workspace.getAgentWorkspaceSnapshot();
  assert.ok(saved, "saving stays enabled");
  assert.equal(hydrated, true);
  assert.equal(saved.sessions[0].messages[0].text, "Hello");
  assert.equal(saved.unresolvedModelCid, cid);
  live.selectLiveOffer("");
  assert.equal(workspace.applyAgentWorkspaceSnapshot(saved), true);
  assert.equal(live.liveContentChoice(), cid);
  live.selectLiveOffer("hosted");
  const hosted = workspace.getAgentWorkspaceSnapshot();
  for (const selection of [hosted, hosted.sessions[0].modelSelection]) {
    assert.equal(selection.liveOfferId, "hosted");
    assert.equal(selection.unresolvedModelCid ?? null, null);
  }
  // Older saves can still have the previous CID alongside the new offer.
  hosted.unresolvedModelCid = cid;
  delete hosted.sessions[0].modelSelection;
  assert.equal(workspace.applyAgentWorkspaceSnapshot(hosted), true);
  assert.equal(live.liveOfferChoice(), "hosted");
  assert.equal(live.liveContentChoice(), null);
  live.selectLiveOffer("");
  workspace.bindAgentWorkspaceStore(null);
});
