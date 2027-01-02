import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import vm from "node:vm";
import { readFileSync } from "node:fs";
import { spoken } from "./words.mjs";

const test = (name, callback) => nodeTest(name, { timeout: 5000 }, callback);

// Import the production controller with its browser-only absolute import mapped
// to the same local module used by the existing Assistant controller fixture.
const asset = path => new URL(`../capsules/${path}`, import.meta.url).href;
const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/assistant/browser/assistant.js", import.meta.url), "utf8"))
  .replace('"/apps/home/home-clipboard-client.js?v=home-20261227a"', JSON.stringify(asset("home/browser/home-clipboard-client.js")))
  .replace('"./math.js"', JSON.stringify(asset("../scripts/fixtures/former-pages/assistant/browser/math.js")))
  .replace('"./agent-state.js"', JSON.stringify(asset("../scripts/fixtures/former-pages/assistant/browser/agent-state.js")))
  .replace('"./model-selection.js"', JSON.stringify(asset("_shared/model-selection.js")))
  .replace('"./model-contract.js"', JSON.stringify(asset("../scripts/fixtures/former-pages/assistant/browser/model-contract.js")));
const { createAssistantApp } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
const clone = value => structuredClone(value);
const runId = `run:sha256:${"a".repeat(64)}`;
const output = { schema: "elastos.model.output.content/v1", resource_id: "elastos://content/studio-fixture" };
const offer = { id: "studio-fixture", title: "Fixture video", operation: "video.generate",
  input_modalities: ["application/json"], output_modalities: ["application/json"] };
const response = data => ({ ok: true, status: 200, json: async () => clone(data) });
const completed = (result = output) => response({ status: "ok", data: {
  schema: "elastos.model.run/v1", run_id: runId, status: "completed", sequence_cursor: 1,
  terminal: { output: result },
} });
const events = (cursor = 8, result = output) => response({ status: "ok", data: {
  schema: "elastos.model.run-events/v1", run_id: runId, next_cursor: cursor, has_more: false,
  events: [{ sequence: cursor, kind: "output", terminal: true, data: result }],
} });
const defer = () => {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
};
const flush = () => new Promise(setImmediate);

async function fixture(t, { mode = "studio", studioState = {}, beforeCreate = async () => true,
  create = async () => completed(), readEvents = async () => events(), offers = null,
  cancel = async () => completed() } = {}) {
  const calls = [], savedBeforeCreate = [], snapshots = [], timers = new Map();
  let ordinal = 0, timerId = 0;
  const app = createAssistantApp({
    studioOnly: mode === "studio", studioSessionId: "studio-session", studioState,
    homeToken: "fixture-token", homeOrigin: "https://home.example",
    cryptoRef: { randomUUID: () => `fixture-request-${++ordinal}` },
    nowFn: () => 1000,
    setTimeoutFn: callback => { const id = ++timerId; timers.set(id, callback); return id; },
    clearTimeoutFn: id => timers.delete(id),
    homeClipboardClientFactory: () => ({ start() {}, stop() {} }),
    onStateChange: view => snapshots.push(clone(view)),
    beforeRunCreate: async pending => {
      // This is the host's persistence seam. The complete pending identity must
      // be observable here before the HTTP side effect is allowed to begin.
      savedBeforeCreate.push({ pending: clone(pending), view: clone(app.snapshot()) });
      return beforeCreate(pending);
    },
    fetchFn: async (url, init = {}) => {
      assert.equal(init.headers["x-elastos-home-token"], "fixture-token");
      const body = init.body ? JSON.parse(init.body) : null;
      calls.push({ url, body });
      if (url === "/api/provider/model/offers_list" && offers) return offers();
      if (url === "/api/provider/model/offers_list") return response({ offers: [mode === "chat"
        ? { id: "chat-fixture", title: "Fixture text", operation: "text.generate",
          input_modalities: ["text/plain"], output_modalities: ["text/plain"] } : offer] });
      if (url === "/api/apps/assistant/workspace" && init.method === "GET") {
        return response({ schema: "elastos.assistant.workspace/v1", revision: 0, sessions: [], draft: "" });
      }
      if (url === "/api/capsules/catalog") return response({ capsules: [] });
      if (url === "/api/provider/model/runs_create") {
        if (mode === "studio") {
          assert.ok(savedBeforeCreate.length, "create requires a prior persistence callback");
          assert.equal(body.request_id, savedBeforeCreate.at(-1).pending.createRequestId);
          assert.equal(savedBeforeCreate.at(-1).view.activeRun.createRequestId, body.request_id);
        }
        return create(body);
      }
      if (url === "/api/provider/model/runs_events") return readEvents(body);
      if (url === "/api/provider/model/runs_cancel") return cancel(body);
      throw new Error(`Unexpected request: ${url}`);
    },
  });
  t.after(() => app.dispose());
  await app.initialize();
  return { app, calls, savedBeforeCreate, snapshots, timers,
    operations: () => calls.filter(call => call.url.includes("/runs_")) };
}

test("Studio uses the current Home token through refresh, creation, polling and stop", async t => {
  let token = "launch";
  const requests = [];
  const timers = new Map();
  let timerId = 0;
  const app = createAssistantApp({
    studioOnly: true, studioSessionId: "studio-session",
    getHomeToken: () => token,
    setTimeoutFn: callback => { const id = ++timerId; timers.set(id, callback); return id; },
    clearTimeoutFn: id => timers.delete(id),
    homeClipboardClientFactory: () => ({}),
    fetchFn: async (url, { headers }) => {
      const operation = url.split("/").at(-1);
      requests.push([operation, headers["x-elastos-home-token"]]);
      if (operation === "offers_list") return response({ offers: [offer] });
      if (operation === "catalog") return response({ capsules: [] });
      if (operation === "runs_create") {
        token = "renewed-during-run";
        return response({ status: "ok", data: {
          schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0,
        } });
      }
      if (operation === "runs_events") return response({ data: { run_id: runId, next_cursor: 0, has_more: false, events: [] } });
      if (operation === "runs_cancel") return completed();
      throw new Error(url);
    },
  });
  t.after(() => app.dispose());
  await app.initialize();
  token = "renewed";
  await app.refreshModels();
  app.setDraft("A harbour at night");
  assert.equal(app.snapshot().sendDisabled, false);
  assert.equal(await app.sendDraft(), true);
  await flush();
  assert.equal(timers.size, 1, "the next poll waits for the test clock");
  assert.equal(await app.stopRun(), true);
  assert.deepEqual(requests, [
    ["offers_list", "launch"], ["catalog", "launch"],
    ["offers_list", "renewed"], ["catalog", "renewed"], ["runs_create", "renewed"],
    ["runs_events", "renewed-during-run"], ["runs_cancel", "renewed-during-run"],
  ]);
});

test("Assistant uses the current Home token for the workspace, controls and clipboard", async t => {
  let token = "", save;
  const requests = [], posts = [], clipboard = [];
  const app = createAssistantApp({
    getHomeToken: () => token, homeOrigin: "https://home.example",
    targetWindow: { postMessage: message => posts.push(message) },
    setTimeoutFn: callback => { save = callback; return 1; },
    clearTimeoutFn: () => { save = null; },
    homeClipboardClientFactory: ({ homeToken }) => ({
      setHomeToken(value) { homeToken = value; },
      start() { clipboard.push(homeToken); },
      writeText() { clipboard.push(homeToken); },
    }),
    fetchFn: async (url, { method, headers }) => {
      requests.push([method, url.split("/").at(-1), headers["x-elastos-home-token"]]);
      if (url.endsWith("/offers_list")) return response({ offers: [{ id: "chat", title: "Chat",
        operation: "text.generate", input_modalities: ["text/plain"], output_modalities: ["text/plain"] }] });
      if (url.endsWith("/catalog")) return response({ capsules: [] });
      if (url.endsWith("/workspace")) return response({ sessions: [{ id: "chat",
        messages: [{ role: "user", content: "Hello" }] }] });
      throw new Error(url);
    },
  });
  t.after(() => app.dispose());
  token = "launch";
  await app.initialize();
  assert.deepEqual(requests, [["POST", "offers_list", token], ["GET", "catalog", token], ["GET", "workspace", token]]);
  token = "renewed";
  app.setDraft("Continue");
  assert.equal(app.snapshot().homeToken, token);
  assert.equal(app.snapshot().sendDisabled, false);
  assert.equal(app.snapshot().copyDisabled, false);
  assert.equal(app.openModels(), true);
  assert.equal(posts[0].homeToken, token);
  assert.equal(await app.copyTranscript(), true);
  assert.deepEqual(clipboard, ["launch", "renewed"]);
  save();
  await flush();
  assert.deepEqual(requests.at(-1), ["PUT", "workspace", token]);
  token = "";
  app.setDraft("Wait");
  assert.equal(save, null);
  assert.equal(app.snapshot().sendDisabled, true);
  assert.equal(app.snapshot().copyDisabled, true);
  assert.equal(app.openModels(), false);
});

for (const mode of ["studio", "chat"]) {
  for (const lateRequest of ["Stop", "poll"]) {
    for (const failure of ["transport failure", "error reply"]) {
      test(`${mode} preserves completed output and history after a late ${lateRequest} ${failure}`, async t => {
        const poll = defer(), stop = defer();
        const pollStarted = defer(), stopStarted = defer();
        const result = mode === "studio" ? output
          : { schema: "elastos.model.output.text/v1", text: "Completed answer" };
        const f = await fixture(t, {
          mode,
          create: async () => response({ status: "ok", data: {
            schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0,
          } }),
          readEvents: () => { pollStarted.resolve(); return poll.promise; },
          cancel: () => { stopStarted.resolve(); return stop.promise; },
        });
        f.app.setDraft("Keep the confirmed result");
        assert.equal(await f.app.sendDraft(), true);
        await pollStarted.promise;
        const stopping = f.app.stopRun();
        await stopStarted.promise;
        if (lateRequest === "Stop") {
          poll.resolve(events(1, result));
          await flush();
        } else {
          stop.resolve(completed(result));
          assert.equal(await stopping, true);
        }
        const settled = clone(f.app.snapshot());
        assert.equal(settled.activeRun.mode, mode);
        assert.equal(settled.activeRun.terminal, true);
        assert.equal(settled.activeRun.status, "completed");
        assert.deepEqual(settled.activeRun.output, result);
        assert.equal(settled.statusMessage, "");
        if (mode === "studio") {
          assert.equal(settled.studioResult.resourceId, output.resource_id);
          assert.equal(settled.studioHistory[0].status, "completed");
        } else {
          assert.equal(settled.currentSession.messages.at(-1).content, result.text);
        }
        const notificationCount = f.snapshots.length;
        const timerCount = f.timers.size;
        if (lateRequest === "Stop") {
          if (failure === "transport failure") {
            stop.reject(new TypeError("Stop transport failed after completion"));
          } else {
            stop.resolve({ ok: false, status: 503, json: async () => ({ status: "error", message: "busy" }) });
          }
          assert.equal(await stopping, false);
        } else {
          if (failure === "transport failure") {
            poll.reject(new TypeError("poll transport failed after Stop settled"));
          } else {
            poll.resolve({ ok: false, status: 503, json: async () => ({ status: "error", message: "busy" }) });
          }
          await flush();
        }
        assert.equal(f.app.snapshot().activeRun.status, "completed");
        assert.deepEqual(f.app.snapshot(), settled);
        assert.equal(f.snapshots.length, notificationCount);
        assert.equal(f.timers.size, timerCount);
      });
    }
  }
}

test("Studio looks again when Home was away for a moment, says so, and gives up only later", async t => {
  const running = () => response({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0 } });
  for (const away of [3, Infinity]) {
    let looks = 0;
    const f = await fixture(t, { create: async () => running(), readEvents: async () => {
      looks += 1;
      // The second time Home answers, and its words are lost on the way.
      if (looks === 2) return { ok: true, status: 200, json: async () => { throw new TypeError("network error"); } };
      if (looks <= away) throw new TypeError("Failed to fetch");
      return events();
    } });
    f.app.setDraft("A harbour at night");
    await f.app.sendDraft();
    await flush();
    const says = [];
    for (let turn = 0; turn < 12 && f.timers.size; turn += 1) {
      says.push(f.app.snapshot().statusMessage);
      const [[id, look]] = f.timers;
      f.timers.delete(id); look(); await flush(); await flush();
    }
    const view = f.app.snapshot();
    const again = "Home does not answer at the moment. Trying again.";
    if (away === 3) {
      assert.deepEqual(says, [again, again, again]);
      assert.equal(view.activeRun.status, "completed");
      assert.equal(view.statusMessage, "");
    } else {
      assert.deepEqual(says, Array(5).fill(again));
      assert.match(view.statusMessage, /Connection lost\. The run outcome is unknown/);
    }
  }
});

test("Studio keeps saying that a Stop was lost until the run ends, and Stop can be pressed again", async t => {
  const running = { schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0 };
  const nothing = { status: "ok", data: { run_id: runId, next_cursor: 0, has_more: false, events: [] } };
  let away = true, stops = 0;
  const f = await fixture(t, { create: async () => response({ status: "ok", data: running }),
    readEvents: async () => { if (away) throw new TypeError("Failed to fetch"); return response(nothing); },
    cancel: async () => { stops += 1; if (away) throw new TypeError("Failed to fetch"); return completed(); } });
  f.app.setDraft("A harbour at night");
  await f.app.sendDraft();
  await flush();
  const lookAgain = async () => { const [[id, look]] = f.timers; f.timers.delete(id); look(); await flush(); await flush(); };
  assert.equal(await f.app.stopRun(), false);
  const lost = "The stop response was lost. The run outcome is unknown.";
  await lookAgain();
  assert.equal(f.app.snapshot().statusMessage, lost, "Home is still away");
  away = false;
  await lookAgain();
  assert.equal(f.app.snapshot().statusMessage, lost, "Home is back, and the run goes on");
  assert.equal(f.app.snapshot().activeRun.status, "running");
  assert.equal(await f.app.stopRun(), true);
  assert.equal(stops, 2);
  assert.equal(f.app.snapshot().activeRun.status, "completed");
  assert.equal(f.app.snapshot().statusMessage, "");
});

for (const mode of ["studio", "chat"]) {
  test(`${mode} reports an unknown outcome after a lost Stop response on an unfinished run`, async t => {
    const poll = defer(), pollStarted = defer();
    const f = await fixture(t, {
      mode,
      create: async () => response({ status: "ok", data: {
        schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0,
      } }),
      readEvents: () => { pollStarted.resolve(); return poll.promise; },
      cancel: async () => { throw new TypeError("Stop response lost after dispatch"); },
    });
    f.app.setDraft("Keep the unfinished run");
    assert.equal(await f.app.sendDraft(), true);
    await pollStarted.promise;
    assert.equal(f.app.snapshot().activeRun.status, "running");
    assert.equal(f.app.snapshot().activeRun.terminal, false);
    assert.equal(await f.app.stopRun(), false);
    const view = f.app.snapshot();
    assert.equal(view.activeRun.status, "settlement_unknown");
    assert.equal(view.activeRun.terminal, false);
    assert.equal(view.statusMessage, "The stop response was lost. The run outcome is unknown.");
    assert.equal(view.activeRun.cancelRequested, false, "Stop can be pressed again");
    if (mode === "studio") assert.equal(view.studioHistory[0].status, "settlement_unknown");
  });
}

for (const mode of ["studio", "chat"]) {
  for (const request of ["Stop", "poll"]) {
    test(`${mode} keeps existing ${request} error-reply behavior for an unfinished run`, async t => {
      const poll = defer(), pollStarted = defer();
      const errorReply = { ok: false, status: 503,
        json: async () => ({ status: "error", message: "busy" }) };
      const f = await fixture(t, {
        mode,
        create: async () => response({ status: "ok", data: {
          schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0,
        } }),
        readEvents: () => { pollStarted.resolve(); return poll.promise; },
        cancel: async () => errorReply,
      });
      f.app.setDraft("Keep the unfinished run");
      assert.equal(await f.app.sendDraft(), true);
      await pollStarted.promise;
      const timerCount = f.timers.size;
      if (request === "Stop") {
        assert.equal(await f.app.stopRun(), false);
      } else {
        poll.resolve(errorReply);
        await flush();
      }
      const view = f.app.snapshot();
      assert.equal(view.activeRun.terminal, false);
      assert.equal(view.activeRun.status, "running");
      assert.equal(view.statusMessage, "busy");
      assert.equal(view.activeRun.cancelRequested, false, "Stop can be pressed again");
      assert.equal(f.timers.size, timerCount + (request === "poll" ? 1 : 0));
      if (mode === "studio") assert.equal(view.studioHistory[0].status, "running");
    });
  }
}

for (const failure of ["refused", "throws"]) {
  test(`Studio persistence ${failure} prevents create and retains draft/request identity`, async t => {
    const prompt = "Keep this draft 世界 🧭";
    const f = await fixture(t, { studioState: { studioDraft: prompt }, beforeCreate: async () => {
      if (failure === "throws") throw new Error("workspace save failed");
      return false;
    } });
    assert.equal(await f.app.sendDraft(), false);
    assert.deepEqual(f.operations(), []);
    assert.equal(f.app.snapshot().studioDraft, prompt);
    const pending = f.savedBeforeCreate[0].pending;
    assert.equal(pending.prompt, prompt);
    assert.equal(pending.draft, prompt);
    assert.equal(pending.sessionId, "studio-session");
    assert.equal(pending.actorCapsule, "assistant");
    assert.equal(f.app.snapshot().activeRun.createRequestId, pending.createRequestId);
    assert.equal(f.app.snapshot().activeRun.status, "not_sent");
    assert.equal(f.app.snapshot().studioHistory[0].createRequestId, pending.createRequestId);
  });
}

test("Studio double-submit during a delayed create makes one request", async t => {
  const pending = defer(), started = defer();
  const f = await fixture(t, { studioState: { studioDraft: "One deliberate video" },
    create: body => { started.resolve(body); return pending.promise; } });
  const first = f.app.sendDraft();
  await started.promise;
  assert.equal(await f.app.sendDraft(), false);
  assert.equal(f.savedBeforeCreate.length, 1);
  assert.equal(f.operations().length, 1);
  assert.equal(f.app.snapshot().activeRun.status, "submitting");
  pending.resolve(completed());
  assert.equal(await first, true);
  assert.deepEqual(f.operations().map(call => call.url), ["/api/provider/model/runs_create"]);
});

test("Studio says that Home has not answered a request, and takes the answer when it comes", async t => {
  const release = defer(), sent = defer();
  const f = await fixture(t, { create: async () => { sent.resolve(); return release.promise; } });
  f.app.setDraft("A harbour at night");
  const result = f.app.sendDraft();
  await sent.promise;
  assert.equal(f.timers.size, 1);
  [...f.timers.values()][0]();
  assert.match(f.app.snapshot().statusMessage, /Home has not answered this request yet/);
  release.resolve(completed());
  assert.equal(await result, true);
  assert.equal(f.app.snapshot().activeRun.status, "completed");
  assert.equal(f.app.snapshot().statusMessage, "");
  assert.equal(f.timers.size, 0);
});

test("Studio does not say that there are no models when their list was lost", async t => {
  for (const list of [async () => { throw new TypeError("network error"); }, async () => ({})]) {
    const f = await fixture(t, { offers: async () => ({ ok: true, status: 200, json: list }) });
    assert.equal(f.app.snapshot().statusMessage, "Model provider unavailable.");
  }
});

test("lost Studio create response preserves its request across reload without redispatch", async t => {
  const prompt = "Uncertain submission remains editable 🌍";
  const f = await fixture(t, { studioState: { studioDraft: prompt }, create: async () => {
    throw new TypeError("response lost after dispatch");
  } });
  assert.equal(await f.app.sendDraft(), false);
  const saved = clone(f.app.snapshot());
  assert.equal(saved.activeRun.status, "settlement_unknown");
  assert.equal(saved.activeRun.terminal, false);
  assert.equal(saved.activeRun.runId, "");
  assert.equal(saved.activeRun.createRequestId, f.operations()[0].body.request_id);
  assert.equal(saved.studioDraft, prompt);
  assert.equal(saved.studioHistory[0].createRequestId, saved.activeRun.createRequestId);
  assert.equal(await f.app.sendDraft(), false);
  await f.app.resumeRun();
  assert.equal(f.operations().length, 2);
  assert.equal(f.operations()[1].body.request_id, saved.activeRun.createRequestId);
  const restored = await fixture(t, { studioState: saved, create: async () => {
    throw new TypeError("response lost after dispatch");
  } });
  await flush();
  assert.deepEqual(restored.operations(), []);
  await restored.app.resumeRun();
  assert.equal(await restored.app.sendDraft(), false);
  assert.equal(await restored.app.stopRun(), false);
  assert.equal(restored.operations().filter(call => call.url.includes("runs_create")).length, 1);
  assert.equal(restored.operations().find(call => call.url.includes("runs_create")).body.request_id, saved.activeRun.createRequestId);
  assert.equal(restored.app.snapshot().activeRun.createRequestId, saved.activeRun.createRequestId);
  assert.equal(restored.app.snapshot().studioDraft, prompt);
});

test("Studio accepts an exact expired fresh refusal and preserves deliberate retry", async t => {
  for (const exact of [true, false]) {
    let requests = 0;
    const f = await fixture(t, { studioState: { studioDraft: "Keep this deliberate draft" }, create: async body => {
      requests++;
      if (requests > 1) return completed();
      return { ok: false, status: 409, json: async () => ({ status: "error", code: "model_invocation_refused", reason: "request_expired",
        message: "This request is no longer valid. Check the clock of this device and of the computer that runs Home, then try again.", refusal: { schema: "elastos.model.invocation-refusal/v1", scope: "invocation", dispatch: "provider_refused",
          request_id: exact ? body.request_id : "other", offer_id: body.offer_id, operation: body.operation, input_hash: `sha256:${"a".repeat(64)}` } }) };
    } });
    assert.equal(await f.app.sendDraft(), false);
    const first = f.operations()[0].body.request_id;
    assert.match(first, /^model-v1:1000:/);
    assert.equal(f.app.snapshot().studioDraft, "Keep this deliberate draft");
    assert.equal(f.app.snapshot().activeRun.status, exact ? "not_sent" : "settlement_unknown");
    assert.equal(f.app.snapshot().activeRun.terminal, exact);
    if (exact) assert.equal(f.app.snapshot().statusMessage,
      "This request is no longer valid. Check the clock of this device and of the computer that runs Home, then try again.");
    assert.equal(await f.app.sendDraft(), exact);
    assert.equal(requests, exact ? 2 : 1);
    if (exact) assert.notEqual(f.operations()[1].body.request_id, first);
    else assert.equal(f.app.snapshot().activeRun.createRequestId, first);
  }
});

const restoredRun = {
  runId, createRequestId: "original-request", sessionId: "studio-session", actorCapsule: "assistant",
  mode: "studio", offerId: offer.id, operation: offer.operation, afterSequence: 7,
  terminal: false, status: "running", prompt: "Original prompt", draft: "Original prompt",
  outputText: "", pollErrorCount: 0,
};

test("restored same-actor Studio run reads its exact cursor without another create", async t => {
  const f = await fixture(t, { studioState: { activeRun: restoredRun } });
  await flush();
  assert.deepEqual(f.operations().map(call => call.url), ["/api/provider/model/runs_events"]);
  assert.equal(f.operations()[0].body.run_id, runId);
  assert.equal(f.operations()[0].body.after_sequence, 7);
  assert.equal(f.app.snapshot().activeRun.afterSequence, 8);
  assert.equal(f.app.snapshot().activeRun.createRequestId, "original-request");
  assert.equal(f.app.snapshot().activeRun.status, "completed");
  assert.deepEqual(f.app.snapshot().studioHistory[0].output, output);
});


test("restored Studio run at cursor 7 settles from a retained missing-journal page", async t => {
  const f = await fixture(t, {
    studioState: { activeRun: restoredRun },
    readEvents: async body => {
      assert.equal(body.after_sequence, 7);
      return response({ status: "ok", data: {
        schema: "elastos.model.run-events/v1", run_id: runId, next_cursor: 8,
        has_more: false, settlement_source: "runtime_index",
        events: [{ sequence: 8, kind: "settlement_unknown", terminal: true, data: {} }],
      } });
    },
  });
  await flush();
  assert.deepEqual(f.operations().map(call => call.url), ["/api/provider/model/runs_events"]);
  assert.equal(f.operations()[0].body.after_sequence, 7);
  assert.equal(f.app.snapshot().activeRun.afterSequence, 8);
  assert.equal(f.app.snapshot().activeRun.status, "settlement_unknown");
  assert.equal(f.app.snapshot().activeRun.terminal, true);
  assert.equal(f.app.snapshot().activeRun.createRequestId, "original-request");
});

test("a completed pruned journal states that Studio output was not retained", async t => {
  const f = await fixture(t, {
    studioState: { activeRun: restoredRun },
    readEvents: async body => {
      assert.equal(body.after_sequence, 7);
      return response({ status: "ok", data: {
        schema: "elastos.model.run-events/v1", run_id: runId, next_cursor: 8,
        has_more: false, settlement_source: "runtime_index", output_retained: false,
        events: [{ sequence: 8, kind: "completed", terminal: true, data: { output_retained: false } }],
      } });
    },
  });
  await flush();
  assert.deepEqual(f.operations().map(call => call.url), ["/api/provider/model/runs_events"]);
  assert.equal(f.app.snapshot().activeRun.status, "completed");
  assert.equal(f.app.snapshot().activeRun.terminal, true);
  assert.equal(f.app.snapshot().studioResult, null);
  assert.equal(f.app.snapshot().statusMessage, "The run completed. This Runtime did not keep the output.");
});

test("a completed pruned create view states that Studio output was not retained", async t => {
  const pending = defer();
  const started = defer();
  const f = await fixture(t, { studioState: { studioDraft: "Keep this draft" },
    create: body => { started.resolve(body); return pending.promise; } });
  const first = f.app.sendDraft();
  await started.promise;
  pending.resolve(response({ status: "ok", data: {
    schema: "elastos.model.run/v1", run_id: runId, status: "completed", sequence_cursor: 0,
    terminal: { status: "completed" }, settlement_source: "runtime_index", output_retained: false,
  } }));
  assert.equal(await first, true);
  assert.equal(f.app.snapshot().activeRun.status, "completed");
  assert.equal(f.app.snapshot().studioResult, null);
  assert.equal(f.app.snapshot().statusMessage, "The run completed. This Runtime did not keep the output.");
  assert.deepEqual(f.operations().map(call => call.url), ["/api/provider/model/runs_create"]);
});
for (const [label, binding] of [["foreign actor", { actorCapsule: "home-agent" }],
  ["history copy", { attachmentAllowed: false }]]) {
  test(`Studio ${label} retains history without events or cancellation`, async t => {
    const original = { ...restoredRun, ...binding };
    const f = await fixture(t, { studioState: { activeRun: original } });
    await flush();
    await f.app.resumeRun();
    assert.equal(await f.app.stopRun(), false);
    assert.equal(await f.app.sendDraft(), false);
    assert.deepEqual(f.operations(), []);
    const saved = f.app.snapshot().activeRun;
    assert.equal(saved.runId, original.runId);
    assert.equal(saved.createRequestId, original.createRequestId);
    assert.equal(saved.actorCapsule, original.actorCapsule);
    assert.equal(saved.afterSequence, 7);
    assert.equal(saved.status, "settlement_unknown");
  });
}

test("Studio preserves the complete Unicode prompt and previous output history", async t => {
  const prompt = `Full prompt ${"世界🙂 café ".repeat(7000)} END`;
  assert.ok(Buffer.byteLength(prompt) > 40000);
  const history = [{ runId: "previous-run", createRequestId: "previous-request", terminal: true,
    prompt, output: { ...output, resource_id: "elastos://content/previous-output" }, futureMetadata: { retained: true } }];
  const f = await fixture(t, { studioState: { studioHistory: history } });
  f.app.setDraft(prompt);
  assert.equal(f.app.snapshot().studioDraft, prompt);
  assert.equal(await f.app.sendDraft(), true);
  assert.equal(f.operations()[0].body.input.prompt, prompt);
  assert.equal(f.operations()[0].body.input.schema, "elastos.model.input.video/v1");
  assert.equal(f.savedBeforeCreate[0].pending.prompt, prompt);
  assert.equal(f.savedBeforeCreate[0].view.studioDraft, prompt);
  const saved = f.app.snapshot();
  assert.deepEqual(saved.studioHistory[0], history[0]);
  assert.equal(saved.studioHistory.length, 2);
  assert.equal(saved.studioHistory[1].prompt, prompt);
  assert.equal(saved.studioHistory[1].draft, prompt);
  assert.deepEqual(saved.studioHistory[1].output, output);
  assert.equal(saved.studioResult.resourceId, output.resource_id);
  const restored = await fixture(t, { studioState: clone(saved) });
  await flush();
  assert.deepEqual(restored.app.snapshot().studioHistory, saved.studioHistory);
  assert.deepEqual(restored.operations(), []);
});

test("Check uses only the original Studio offer", async t => {
  for (const [offerId, listed] of [
    ["missing", offer],
    ["", { ...offer, id: "" }],
    [offer.id, { ...offer, operation: "image.generate" }],
  ]) {
    const f = await fixture(t, {
      offers: async () => response({ offers: [listed] }),
      studioState: { activeRun: { ...restoredRun, runId: "", offerId, status: "settlement_unknown" } },
    });
    assert.equal(await f.app.resumeRun(), false);
    assert.deepEqual(f.operations(), []);
  }
});

test("Check waits for a pending retry and stops when Studio closes", async t => {
  const pending = defer();
  let requests = 0;
  const f = await fixture(t, { studioState: { studioDraft: "A fox" }, create: async () => {
    if (++requests === 1) throw new TypeError("lost");
    return pending.promise;
  } });
  assert.equal(await f.app.sendDraft(), false);
  const first = f.app.resumeRun();
  const second = f.app.resumeRun();
  f.app.dispose();
  const third = f.app.resumeRun();
  pending.resolve(completed());
  await Promise.all([first, second, third]);
  assert.equal(requests, 2);
  assert.equal(f.app.snapshot().activeRun.runId, "");
});

test("Check finishes only a matching expired Studio request", async t => {
  for (const exact of [true, false]) {
    let requests = 0;
    const f = await fixture(t, { studioState: { studioDraft: "A fox" }, create: async body => {
      if (++requests === 1) throw new TypeError("lost");
      return { ok: false, status: 409, json: async () => ({
        status: "error", code: "model_invocation_refused", reason: "request_expired",
        refusal: { schema: "elastos.model.invocation-refusal/v1", scope: "invocation", dispatch: "provider_refused",
          request_id: exact ? body.request_id : "other", offer_id: body.offer_id, operation: body.operation,
          input_hash: `sha256:${"a".repeat(64)}` },
      }) };
    } });
    assert.equal(await f.app.sendDraft(), false);
    assert.equal(await f.app.resumeRun(), false);
    assert.equal(f.app.snapshot().activeRun.status, exact ? "not_sent" : "settlement_unknown");
    assert.equal(f.app.snapshot().activeRun.terminal, exact);
    assert.equal(f.app.snapshot().studioDraft, "A fox");
  }
});

test("deleting a Studio session cancels its run and disposes its controller", async t => {
  const studio = { activeRun: restoredRun };
  const f = await fixture(t, { studioState: studio, readEvents: () => defer().promise });
  const session = { id: restoredRun.sessionId, studio };
  const window = new EventTarget();
  const element = () => ({ append() {}, after() {}, addEventListener() {}, setAttribute() {} });
  const dispose = t.mock.method(f.app, "dispose");
  const modes = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/assistant/browser/assistant-modes.js", import.meta.url), "utf8"))
    .replace(/^import .*;$/gm, "").replace("export async function", "async function");
  const bind = vm.runInNewContext(modes + "\nbindAssistantModes", {
    window, URL, location: { href: "https://home.example/" }, structuredClone,
    document: { body: { dataset: {} }, querySelector: element, querySelectorAll: () => [],
      createElement: element, addEventListener() {} },
    getAgentWorkspaceSnapshot: () => ({ sessions: [session] }),
    getAssistantSession: () => session, getHomeGuiLaunchToken: () => "fixture",
    createAssistantApp: () => ({ ...f.app, initialize() {} }),
    fetchModelOffers: async () => ({}), eligibleStudioOffers: () => [],
    bindWorkspaceMergeGuard() {}, applyAssistantModeDraft() {}, setAssistantMode() {}, setAssistantWorkspaceField() {},
  });
  await bind();
  const remove = sessionId => window.dispatchEvent(new CustomEvent("assistant:session-deleted", { detail: { sessionId } }));
  remove("another-session");
  assert.equal(dispose.mock.callCount(), 0);
  assert.equal(f.operations().some(call => call.url.endsWith("/runs_cancel")), false);
  remove(session.id);
  const cancels = f.operations().filter(call => call.url.endsWith("/runs_cancel"));
  assert.deepEqual(cancels.map(call => call.body.run_id), [runId]);
  assert.equal(dispose.mock.callCount(), 1);
});
