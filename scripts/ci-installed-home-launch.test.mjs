import assert from "node:assert/strict";
import test from "node:test";
import { createAssistantFrameReadiness } from "../capsules/home-gui/browser/home-agent-message-contract.js";
import { openInstalledApp } from "./ci-installed-home-navigation.mjs";
import { publicJourneyFailure } from "./ci-installed-home-failure.mjs";

// A visible desktop can precede the signed summary. That summary can put the
// setup sheet over the dock, and the mounted app can still be loading.
function launch(target, blocked) {
  const calls = [];
  let sheet = false, opened = false;
  const timeout = () => { throw Object.assign(new Error("fixture deadline"), { name: "TimeoutError" }); };
  const frame = {
    waitForURL: async (match, options) => {
      assert(match(new URL(`https://home.invalid/apps/${target}/`)));
      assert(options.timeout > 0 && options.timeout <= 500);
      calls.push("route");
    },
    locator,
  };
  function locator(selector) {
    return {
      last() { return this; },
      isVisible: async () => selector === "#setup-sheet" ? sheet : opened,
      click: async () => {
        if (selector === "#setup-sheet-close") {
          calls.push("dismiss");
          sheet = false;
        } else {
          calls.push(sheet ? "covered" : "launch");
          opened = !sheet;
        }
      },
      waitFor: async ({ state, timeout: limit }) => {
        assert(limit > 0 && limit <= 500);
        if (selector.startsWith("body")) {
          assert.match(selector, /data-home-status="ready".*data-home-authority="signed"/);
          calls.push("summary");
          sheet = true;
          if (blocked === "shell" || (blocked === "reset" && selector.includes(":not([data-stage-reset])"))) timeout();
        } else if (selector === "#setup-sheet") {
          assert.equal(state, "hidden");
          assert.equal(sheet, false);
          calls.push("hidden");
          if (blocked === "sheet") timeout();
        } else if (selector === "#desktop") {
          assert.equal(state, "visible");
        } else if (selector === '#agent-harness.is-visible[aria-hidden="false"]') {
          const readiness = createAssistantFrameReadiness();
          const docId = "a".repeat(32);
          readiness.receive({ type: "home-agent:hello", docId });
          const change = readiness.receive({ type: "home-agent:ready", docId: blocked === "room" ? "b".repeat(32) : docId });
          if (change !== "show") timeout();
          calls.push("room");
        } else {
          if (!opened) timeout();
          if (selector.includes("data-frame-visible")) {
            assert.match(selector, /window-active/);
            assert(selector.includes('data-frame-visible-cause="load"'));
            if (blocked === "window") timeout();
            calls.push("window");
          }
        }
      },
      elementHandle: async () => ({ contentFrame: async () => frame }),
    };
  }
  return { calls, frame, open: () => openInstalledApp({ frameLocator: () => ({ locator }) }, target, 500) };
}

for (const target of ["marketplace", "assistant"]) {
  test(`${target} waits for late setup and the active app before returning`, async () => {
    const app = launch(target);
    const result = await app.open().catch(error => error.name);
    assert.deepEqual(app.calls, ["summary", "dismiss", "hidden", "launch",
      ...(target === "assistant" ? ["route", "room"] : ["window", "route"])]);
    assert.equal(result, app.frame);
  });
}

test("a covered dock, an unrevealed window or a stale Assistant never passes", async () => {
  for (const blocked of ["shell", "reset", "sheet", "window", "room"]) {
    const app = launch(blocked === "room" ? "assistant" : "marketplace", blocked);
    await assert.rejects(app.open, { name: "TimeoutError", message: "fixture deadline" });
    assert.equal(app.calls.filter(call => call === "launch").length, ["shell", "reset", "sheet"].includes(blocked) ? 0 : 1);
    assert(!app.calls.includes("covered"));
  }
});

test("admission and engine refusal report only the exact public check", () => {
  for (const [stage, checks] of Object.entries({
    model_package_admission: ["open_marketplace", "catalog", "model_detail", "get", "model_ready"],
    engine_absent_refusal: ["first_refusal", "retry", "retry_refusal", "open_assistant", "composer"],
  })) {
    const error = { name: "TimeoutError", message: "home_token=private" };
    for (const check of checks) {
      assert.deepEqual(publicJourneyFailure(error, stage, check), { failure_stage: stage, failure: "timeout", failure_check: check });
    }
    assert.deepEqual(publicJourneyFailure(error, stage, error.message), { failure_stage: stage, failure: "timeout" });
  }
});

test("an expired or invalid launch deadline stops before the dock", async () => {
  for (const limit of [0, -1, Infinity, NaN]) {
    const page = { frameLocator: () => ({ locator: () => ({ waitFor: assert.fail }) }) };
    await assert.rejects(openInstalledApp(page, "marketplace", limit),
      { name: "TimeoutError", message: "Installed Home launch deadline expired" });
  }
});

test("an unsupported app cannot launch Marketplace", async () => {
  for (const target of ["wallet", "MARKETPLACE", "MarketPlace", "assistants", "assistant?", "assistant#",
    "", ".", "..", "[::1]", { assistant: "marketplace" }]) {
    const app = launch(target);
    await assert.rejects(app.open, { code: "ERR_ASSERTION", message: /Unsupported installed Home app/ });
    assert.deepEqual(app.calls, []);
  }
});

test("a slow summary spends the same budget as the dock and frame", async t => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const app = launch("marketplace");
  const opening = app.open();
  now = 501;
  await assert.rejects(opening, { name: "TimeoutError", message: "Installed Home launch deadline expired" });
  assert.deepEqual(app.calls, ["summary"]);
});
