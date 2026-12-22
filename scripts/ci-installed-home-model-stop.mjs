import assert from "node:assert/strict";
import { assertJourneyEqual } from "./ci-installed-home-failure.mjs";

export async function stopInstalledModelRun({ assistant, startTurn, resourceAction }) {
  // Start this answer first: Home may already have released the idle engine.
  // Bind the live engine only after Runtime accepts a run that has not ended.
  // Text may arrive with a terminal; Runtime acceptance is the Stop trigger.
  const owner = await startTurn();
  assertJourneyEqual("stop_create_terminal", Boolean(owner.run.terminal), false);
  await resourceAction("engine_running");
  const cancelled = assistant.page().waitForResponse(response => response.url().endsWith("/api/provider/model/runs_cancel") &&
    response.request().frame() === assistant && response.request().postDataJSON()?.run_id === owner.run.run_id, { timeout: 30000 });
  cancelled.catch(() => {});
  await assistant.locator('#agent-composer-send[data-mode="stop"]').click();
  assertJourneyEqual("stop_cancel_http_ok", (await cancelled).ok(), true);
  assertJourneyEqual("stop_terminal_status", (await owner.terminal).status, "cancelled");
  const closed = await resourceAction("engine_stopped");
  assertJourneyEqual("stop_whole_engine_exit", closed.whole_engine_exit, true);
  assertJourneyEqual("stop_runtime_unchanged", closed.runtime_unchanged, true);
  await assistant.locator('#agent-composer-send[data-mode="send"]').waitFor({ state: "visible", timeout: 10000 });
  return owner;
}

/** Send longer prompts until the outside observer of the engine's box is done.
 *
 * It counts only a prompt that outlasts its check, and the greeting can be too
 * short for that. It leaves `done` when it has an answer, good or bad. Returns
 * how many prompts were added. */
export async function promptUntilBoxObserved({ done, sendLongPrompt, wait, maxTurns = 8 }) {
  for (let turns = 0; ; turns++) {
    // The check of the prompt that just ended may still be finishing.
    for (let step = 0; step < 20; step++) {
      if (done()) return turns;
      await wait(100);
    }
    assert(turns < maxTurns, "the engine's box was never read while a prompt was running");
    assert.equal((await sendLongPrompt()).status, "completed", "a longer prompt completes");
  }
}
