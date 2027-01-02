// Deleting a Studio chat does not put it back when a later Studio update arrives.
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
  requestAnimationFrame: () => 1, cancelAnimationFrame() {},
});
globalThis.requestAnimationFrame = window.requestAnimationFrame;

const workspace = await import("../scripts/fixtures/former-pages/assistant/browser/agent-workspace.js");
const sessions = await import("../scripts/fixtures/former-pages/assistant/browser/agent-sessions.js");
const stream = await import("../scripts/fixtures/former-pages/assistant/browser/agent-stream.js");

test("a Studio update after delete does not restore the chat", () => {
  globalThis.document = {
    querySelector: () => null,
    createElement: () => ({ addEventListener() {} }),
    getElementById: () => null,
    addEventListener() {},
    removeEventListener() {},
  };
  const ctx = {
    sessions: [{
      id: "studio-1",
      title: "Studio",
      mode: "studio",
      messages: [],
      studio: { studioDraft: "A fox", activeRun: { runId: "run:1", terminal: false } },
    }],
    activeSessionId: "studio-1",
    streamGeneration: 0,
    turnBusy: false,
    streamTimer: 0,
    followUpQueue: [],
  };
  workspace.bindAgentWorkspaceStore({
    getSessions: () => ctx.sessions,
    setSessions: (next) => { ctx.sessions = next; },
    getActiveSessionId: () => ctx.activeSessionId,
    setActiveSessionId: (id) => { ctx.activeSessionId = id; },
    getSessionMode: () => "studio",
    setSessionMode() {},
    getComposerDraft: () => ({ text: "", parts: [] }),
    applyComposerDraft() {},
    getWorkspaceHydrated: () => true,
    setWorkspaceHydrated() {},
  });
  stream.bindAgentStream(ctx, { streamEl: () => null, titleEl: () => null });
  sessions.bindAgentSessions(ctx, {
    sessionListEl: () => null,
    syncTruthStrip() {},
  });
  const original = { ...ctx.sessions[0] };
  sessions.deleteSession("studio-1");
  assert.equal(ctx.sessions.length, 0);
  assert.equal(workspace.setAssistantSessionStudio("studio-1", { studioDraft: "late" }, original), false);
  assert.equal(ctx.sessions.length, 0);
});
