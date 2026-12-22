import assert from "node:assert/strict";
import test from "node:test";
import { promptUntilBoxObserved, stopInstalledModelRun } from "./ci-installed-home-model-stop.mjs";

function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
}

function fixture({ holdSettlement = false, status = "cancelled" } = {}) {
  const calls = [], terminal = deferred(), cancelled = deferred(), clicked = deferred();
  let settled;
  const settle = value => { settled ??= value; terminal.resolve({ status: settled }); };
  const owner = { run: { run_id: "run:fixture", status: "running", terminal: null }, terminal: terminal.promise };
  const response = (frame, runId) => ({
    url: () => "http://fixture/api/provider/model/runs_cancel", ok: () => true,
    request: () => ({ frame: () => frame, postDataJSON: () => ({ run_id: runId }) }),
  });
  const assistant = {
    page: () => ({ waitForResponse: predicate => {
      calls.push("observe_cancel");
      assert.equal(predicate(response({}, owner.run.run_id)), false, "another frame cannot settle this Stop");
      assert.equal(predicate(response(assistant, "run:other")), false, "another run cannot settle this Stop");
      assert.equal(predicate(response(assistant, owner.run.run_id)), true);
      return cancelled.promise;
    } }),
    // A short reply can deliver text and a terminal in the same events page.
    waitForFunction: async () => { calls.push("visible_text"); settle("completed"); },
    locator: selector => ({
      click: async () => {
        assert.equal(selector, '#agent-composer-send[data-mode="stop"]');
        calls.push("click_stop");
        if (!holdSettlement) settle(status); // A completed run keeps its terminal result.
        cancelled.resolve(response(assistant, owner.run.run_id));
        clicked.resolve();
      },
      waitFor: async () => {
        assert.equal(selector, '#agent-composer-send[data-mode="send"]');
        assert.equal(settled, "cancelled");
        calls.push("assistant_settled");
      },
    }),
  };
  return {
    assistant, owner, calls, clicked: clicked.promise, settle,
    startTurn: async () => { calls.push("accepted"); return owner; },
    resourceAction: async action => {
      calls.push(action);
      if (action === "engine_stopped") assert.equal(settled, "cancelled");
      return { whole_engine_exit: true, runtime_unchanged: true };
    },
  };
}

test("Stop cancels an accepted run when visible text may already be terminal", async () => {
  const app = fixture();
  assert.equal(await stopInstalledModelRun(app), app.owner);
  assert.deepEqual(app.calls, ["accepted", "engine_running", "observe_cancel", "click_stop", "engine_stopped", "assistant_settled"]);
});

test("Stop does not bind the engine after the accepted run has already ended", async () => {
  const app = fixture();
  app.owner.run.terminal = { status: "completed" };
  await assert.rejects(stopInstalledModelRun(app), error => error.journeyAssertion === "stop_create_terminal"
    && error.journeyActual === true && error.journeyExpected === false);
  assert.deepEqual(app.calls, ["accepted"]);
});

test("Stop waits for Runtime's terminal and Assistant's settled control", async () => {
  const app = fixture({ holdSettlement: true });
  const stopping = stopInstalledModelRun(app);
  stopping.catch(() => {});
  await app.clicked;
  assert(!app.calls.includes("engine_stopped"));
  assert(!app.calls.includes("assistant_settled"));
  app.settle("cancelled");
  await stopping;
  assert.deepEqual(app.calls.slice(-2), ["engine_stopped", "assistant_settled"]);
});

test("a successful cancel response still requires the exact cancelled terminal", async () => {
  const app = fixture({ status: "failed" });
  await assert.rejects(stopInstalledModelRun(app), error => error.journeyAssertion === "stop_terminal_status"
    && error.journeyActual === "failed" && error.journeyExpected === "cancelled");
  assert(!app.calls.includes("assistant_settled"));
});

function observation({ doneAfter, status = "completed" }) {
  let sent = 0, waits = 0;
  return {
    counts: () => ({ sent, waits }),
    run: maxTurns => promptUntilBoxObserved({
      done: () => sent >= doneAfter, wait: async () => { waits++; }, maxTurns,
      sendLongPrompt: async () => { sent++; return { status }; },
    }),
  };
}

test("a greeting that was observed needs no other prompt", async () => {
  const seen = observation({ doneAfter: 0 });
  assert.equal(await seen.run(8), 0);
  assert.deepEqual(seen.counts(), { sent: 0, waits: 0 });
});

test("longer prompts follow only until the box was read", async () => {
  const seen = observation({ doneAfter: 2 });
  assert.equal(await seen.run(8), 2);
  assert.equal(seen.counts().sent, 2);
});

test("a box that is never read, or a prompt that fails, fails the journey", async () => {
  const never = observation({ doneAfter: Infinity });
  await assert.rejects(never.run(3), /never read while a prompt was running/);
  assert.equal(never.counts().sent, 3);
  await assert.rejects(observation({ doneAfter: 1, status: "failed" }).run(3), /longer prompt completes/);
});
