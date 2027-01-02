// A refused create is finished; an unknown create without a run ID can be checked again.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test as nodeTest } from "node:test";
import { spoken } from "./words.mjs";

const test = (name, callback) => nodeTest(name, { timeout: 5000 }, callback);
const asset = (path) => new URL(`../capsules/${path}`, import.meta.url).href;
const source = spoken(readFileSync(new URL("../scripts/fixtures/former-pages/assistant/browser/assistant.js", import.meta.url), "utf8"))
  .replace('"/apps/home/home-clipboard-client.js?v=home-20261227a"', JSON.stringify(asset("home/browser/home-clipboard-client.js")))
  .replace('"./math.js"', JSON.stringify(asset("../scripts/fixtures/former-pages/assistant/browser/math.js")))
  .replace('"./agent-state.js"', JSON.stringify(asset("../scripts/fixtures/former-pages/assistant/browser/agent-state.js")))
  .replace('"./model-selection.js"', JSON.stringify(asset("_shared/model-selection.js")))
  .replace('"./model-contract.js"', JSON.stringify(asset("../scripts/fixtures/former-pages/assistant/browser/model-contract.js")));
const { createAssistantApp } = await import(`data:text/javascript,${encodeURIComponent(source)}`);
const offer = {
  id: "studio-fixture", title: "Fixture video", operation: "video.generate",
  input_modalities: ["application/json"], output_modalities: ["application/json"],
};
const response = (data, status = 200) => ({ ok: status === 200, status, json: async () => structuredClone(data) });
const runId = `run:sha256:${"a".repeat(64)}`;

async function fixture(t, create) {
  const calls = [];
  const app = createAssistantApp({
    studioOnly: true, studioSessionId: "studio-session", studioState: { studioDraft: "A fox" },
    homeToken: "fixture-token", homeOrigin: "https://home.example",
    cryptoRef: { randomUUID: () => "fixture-request" },
    nowFn: () => 1000,
    setTimeoutFn: () => 1, clearTimeoutFn() {},
    homeClipboardClientFactory: () => ({ start() {}, stop() {} }),
    beforeRunCreate: async () => true,
    fetchFn: async (url, init = {}) => {
      const body = init.body ? JSON.parse(init.body) : null;
      calls.push({ url, body });
      if (url === "/api/provider/model/offers_list") return response({ offers: [offer] });
      if (url === "/api/provider/model/runs_create") return create(body, calls.filter((call) => call.url.includes("runs_create")).length);
      throw new Error(`Unexpected request: ${url}`);
    },
  });
  t.after(() => app.dispose());
  await app.initialize();
  return { app, calls };
}

test("a confirmed create refusal is finished and Send can try again", async (t) => {
  const f = await fixture(t, async (_body, n) => n === 1
    ? response({ status: "error", message: "no" }, 403)
    : response({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: runId, status: "completed", sequence_cursor: 1, terminal: { output: { schema: "elastos.model.output.content/v1", resource_id: "elastos://content/x" } } } }));
  assert.equal(await f.app.sendDraft(), false);
  assert.equal(f.app.snapshot().activeRun.terminal, true);
  f.app.setDraft("A fox");
  assert.equal(await f.app.sendDraft(), true);
});

test("Check recovers an unknown create that has no run ID", async (t) => {
  const f = await fixture(t, async (body, n) => {
    if (n === 1) throw new TypeError("lost");
    return response({ status: "ok", data: { schema: "elastos.model.run/v1", run_id: runId, status: "running", sequence_cursor: 0 } });
  });
  assert.equal(await f.app.sendDraft(), false);
  assert.equal(f.app.snapshot().activeRun.runId, "");
  const requestId = f.app.snapshot().activeRun.createRequestId;
  await f.app.resumeRun();
  const creates = f.calls.filter((call) => call.url.includes("runs_create"));
  assert.equal(creates.length, 2);
  assert.equal(creates[1].body.request_id, requestId);
  assert.equal(f.app.snapshot().activeRun.runId, runId);
});
