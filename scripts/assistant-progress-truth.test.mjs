import { pageFolder } from "./lib/app-page-folder.mjs";
import assert from "node:assert/strict";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "./system-uiux-fixture.mjs";
import { createProgressController } from "../scripts/fixtures/former-pages/assistant/browser/agent-progress.js";

/** One turn as the page runs it: every status the person sees, and what stays. */
function turn(t, during) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  globalThis.window = globalThis;
  t.after(() => { delete globalThis.window; });
  const seen = [];
  const progress = createProgressController({ generationId: 1, onChange: ({ currentText }) => {
    if (currentText && currentText !== seen.at(-1)) seen.push(currentText);
  } });
  progress.dispatch({ type: "PHASE_CHANGED", phase: "planning", source: "system" });
  progress.dispatch({ type: "REVEAL" });
  progress.dispatch({ type: "PHASE_CHANGED", phase: "analyzing", source: "system" });
  during(progress);
  for (let second = 0; second < 40; second += 1) t.mock.timers.tick(1000);
  progress.dispatch({ type: "ANSWER_STARTED", chars: 5 });
  for (let second = 0; second < 40; second += 1) t.mock.timers.tick(1000);
  progress.dispatch({ type: "GENERATION_DONE" });
  return { seen, steps: progress.getState().milestones.map(({ text }) => text) };
}

test("forty seconds of thinking say thinking, and no step stays with the answer", t => {
  const { seen, steps } = turn(t, () => {});
  assert.deepEqual(seen, ["Thinking…", "Writing the answer…", "Thought"]);
  assert.deepEqual(steps, []);
});

test("a tool that ran is a step that stays with the answer", t => {
  const { seen, steps } = turn(t, progress => {
    t.mock.timers.tick(1500);
    progress.dispatch({ type: "TOOL_STARTED", phase: "reading", subject: "the plan" });
    t.mock.timers.tick(1500);
    progress.dispatch({ type: "TOOL_FINISHED" });
  });
  assert.deepEqual(seen, ["Thinking…", "Reviewing the plan…", "Thinking…", "Writing the answer…", "✓ 1 step"]);
  assert.deepEqual(steps, ["Reviewed the plan"]);
});

const root = fileURLToPath(new URL("../", import.meta.url));
const types = { ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css" };

test("a reopened chat shows the model's thinking and tool steps, and no invented step", async t => {
  const server = createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://fixture");
    const asset = pathname.match(/^\/apps\/(assistant|home)\/([^?]+)$/);
    if (!asset) {
      response.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      response.end('<!doctype html><title>Chat</title><div id="stream"></div>');
      return;
    }
    const bytes = await readFile(resolve(root, pageFolder(asset[1]), asset[2]));
    response.writeHead(200, { "content-type": types[extname(asset[2])] || "application/octet-stream" });
    response.end(bytes);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const browser = await chromium.launch({ headless: true });
  t.after(async () => {
    await browser.close();
    server.closeAllConnections();
    await new Promise(done => server.close(done));
  });
  const page = await browser.newPage();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  await page.evaluate(async () => {
    const { bindAgentStream, renderActiveSession } = await import("/apps/assistant/agent-stream.js");
    const step = (phase, text, source) => ({ key: `phase:${phase}:*`, phase, kind: "phase", text, source });
    const reply = (text, progress, thinking) => ({ role: "agent", text, thinking, progress, updatedAt: Date.now() - 86_400_000 });
    const host = { streamEl: () => document.querySelector("#stream"), titleEl: () => null };
    bindAgentStream({
      activeSessionId: "one", reasoningVisible: true, followUpQueue: [],
      sessions: [{ id: "one", title: "One", messages: [
        reply("The first answer.", { phase: "done", label: "✓ 2 steps", milestones: [
          step("planning", "Chose an approach"), step("analyzing", "Compared the strongest findings")] }, "What the model thought."),
        reply("The second answer.", { phase: "done", label: "✓ 1 step", milestones: [step("reading", "Read the plan", "tool")] }),
        reply("The third answer.", { phase: "stopped", label: "Stopped", milestones: [step("planning", "Chose an approach")] }),
        reply("The fourth answer.", { phase: "done", label: "✓ 1 step", milestones: [step("planning", "Chose an approach")] }),
      ] }],
    }, new Proxy(host, { get: (target, name) => target[name] ?? (() => null) }));
    renderActiveSession();
  });
  const blocks = page.locator(".agent-progress");
  assert.deepEqual(await blocks.locator(".agent-progress-label").allTextContents(), ["Thought", "✓ 1 step", "Stopped"]);
  assert.deepEqual(await blocks.locator("li").allTextContents(), ["Read the plan"]);
  await blocks.first().locator("summary").click();
  assert.equal(await blocks.first().locator(".agent-progress-raw").innerText(), "What the model thought.");
  assert.doesNotMatch(await page.locator("#stream").textContent(), /Chose|Compared|Thought for/);
});
