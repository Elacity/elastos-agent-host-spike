import assert from "node:assert/strict";
import { assertJourneyEqual } from "./ci-installed-home-failure.mjs";

const TURN_ROUNDS = 3;
const CRASHED = "model backend transport was interrupted";

/** Repeat a check that needs a turn which still runs when the check acts.
 *
 * A small model can end its answer first. Such a round has no result, neither
 * good nor bad, and `round` returns null for it. Every other outcome is the
 * check's result or its error. */
async function untilTurnCaught(label, round, print) {
  for (let number = 1; number <= TURN_ROUNDS; number++) {
    const result = await round(number);
    if (result) return { ...result, rounds: number };
    print(`${label} check, round ${number} of ${TURN_ROUNDS}: the model ended its answer first, so this round has no result.`);
  }
  const never = `${label} check failed: in ${TURN_ROUNDS} rounds the model always ended its answer first, so no running turn was ever reached.`;
  print(never);
  assert.fail(never);
}

/** False once the model has ended the answer by itself. A turn that ended in any
 * other way before the check acted is a fault, and so is one that never starts. */
async function turnRuns(turn, runStatus) {
  const deadline = Date.now() + 15000;
  let status;
  do {
    status = await runStatus(turn);
    if (status !== "prepared") break;
    await new Promise(resolve => setTimeout(resolve, 100));
  } while (Date.now() < deadline);
  if (status === "completed") {
    assertJourneyEqual("ended_turn_status", (await turn.terminal).status, "completed");
    return false;
  }
  assertJourneyEqual("running_turn_status", status, "running");
  return true;
}

/** Crash the engine in the middle of an answer.
 *
 * Home says "running" as the last thing before the crash. An answer can still
 * end between the two: the outside observer first reads the request and looks
 * at every process. Then an unused engine was crashed. */
export async function crashInstalledModelRun({ startTurn, runStatus, resourceAction, visibleFailure, print = console.error }) {
  return untilTurnCaught("Crash", async round => {
    const turn = await startTurn(round);
    assertJourneyEqual("crash_create_terminal", Boolean(turn.run.terminal), false);
    const engine = await resourceAction("engine_running");
    if (!await turnRuns(turn, runStatus)) return null;
    await resourceAction("crash_engine");
    const final = await turn.terminal;
    if (final.status === "completed") {
      // The next turn needs an engine of its own, so this one must be gone.
      await resourceAction("engine_stopped");
      return null;
    }
    assertJourneyEqual("crash_terminal_status", final.status, "failed");
    assert.equal(final.error?.message, CRASHED);
    await visibleFailure(`Model run failed: ${CRASHED}`);
    await resourceAction("engine_stopped");
    return { turn, engine, final };
  }, print);
}

/** The page of a refused question asks again by itself until the person stops it. */
async function stopWaitingQuestion(assistant) {
  await assistant.waitForFunction(() => document.querySelector("[data-agent-stream-status]")?.textContent
    === "Another answer is running. Yours starts when it ends.", null, { timeout: 10000 });
  await assistant.locator('#agent-composer-send[data-mode="stop"]').click();
}

/** Ask for a second turn while the first one runs; Home must refuse it. */
export async function refuseBusyModelRun({ startOwner, startContender, contenderAssistant, runStatus, visibleFailure, print = console.error }) {
  return untilTurnCaught("Busy", async round => {
    const owner = await startOwner(round);
    if (!await turnRuns(owner, runStatus)) return null;
    const contender = await startContender();
    // Home decides while it accepts the second turn. A first turn that still
    // runs now ran then too, and nothing excuses a second one beside it.
    const held = await runStatus(owner);
    const final = await contender.terminal;
    if (final.status === "completed" && held === "completed") return null;
    assertJourneyEqual("busy_terminal_status", final.status, "failed");
    assert.equal(final.error?.code, "model_busy");
    await stopWaitingQuestion(contenderAssistant);
    await visibleFailure("Model is busy.");
    return { owner, contender, final };
  }, print);
}

/** Press Stop on a running turn. Null if the model ended the answer first. */
async function pressStop(assistant, turn, runStatus) {
  const cancelled = assistant.page().waitForResponse(response => response.url().endsWith("/api/provider/model/runs_cancel") &&
    response.request().frame() === assistant && response.request().postDataJSON()?.run_id === turn.run.run_id, { timeout: 30000 });
  cancelled.catch(() => {});
  try { await assistant.locator('#agent-composer-send[data-mode="stop"]').click(); }
  catch (error) {
    // The page takes Stop away once the answer has ended.
    if ((await turn.terminal.catch(() => null))?.status !== "completed") throw error;
    return null;
  }
  // After the end of an answer the page may still show Stop, but sends no
  // cancel. While the turn runs it must send one.
  const held = await runStatus(turn);
  const answer = await cancelled.catch(error => {
    if (held !== "completed") throw error;
    return null;
  });
  // Home's answer says whether the turn had ended before Stop reached it. If it
  // had not, Stop was accepted, and then "completed" is a fault.
  if (answer) assertJourneyEqual("stop_cancel_http_ok", answer.ok(), true);
  const reached = Boolean(answer) && (await answer.json()).data?.status !== "completed";
  const final = await turn.terminal;
  assertJourneyEqual("stop_terminal_status", final.status, reached ? "cancelled" : "completed");
  return reached ? final : null;
}

/** Stop a running turn. `bindEngine` runs once the turn was accepted. */
export async function stopRunningModelTurn({ assistant, startTurn, runStatus, bindEngine = async () => {}, print = console.error }) {
  return untilTurnCaught("Stop", async round => {
    const turn = await startTurn(round);
    assertJourneyEqual("stop_create_terminal", Boolean(turn.run.terminal), false);
    await bindEngine();
    if (!await turnRuns(turn, runStatus)) return null;
    const final = await pressStop(assistant, turn, runStatus);
    return final && { turn, final };
  }, print);
}

export async function stopInstalledModelRun({ assistant, startTurn, runStatus, resourceAction, print }) {
  // Start this answer first: Home may already have released the idle engine.
  // Bind the live engine only after Runtime accepts a run that has not ended.
  // Text may arrive with a terminal; Runtime acceptance is the Stop trigger.
  const { turn } = await stopRunningModelTurn({ assistant, startTurn, runStatus, print,
    bindEngine: () => resourceAction("engine_running") });
  const closed = await resourceAction("engine_stopped");
  assertJourneyEqual("stop_whole_engine_exit", closed.whole_engine_exit, true);
  assertJourneyEqual("stop_runtime_unchanged", closed.runtime_unchanged, true);
  await assistant.locator('#agent-composer-send[data-mode="send"]').waitFor({ state: "visible", timeout: 10000 });
  return turn;
}

/** Send longer prompts until the outside observer of the engine's box is done.
 *
 * It counts only a prompt that outlasts its check, and the greeting can be too
 * short for that. It leaves `done` when it has an answer, good or bad. Returns
 * how many prompts were added. */
export async function promptUntilBoxObserved({ done, sendLongPrompt, wait, maxTurns = 8, print = console.error }) {
  for (let turns = 0; ; turns++) {
    // The check of the prompt that just ended may still be finishing.
    for (let step = 0; step < 20; step++) {
      if (done()) return turns;
      await wait(100);
    }
    if (turns >= maxTurns) {
      const never = `Box check failed: ${maxTurns} longer prompts ended and the engine's box was never read while a prompt was running.`;
      print(never);
      assert.fail(never);
    }
    assert.equal((await sendLongPrompt()).status, "completed", "a longer prompt completes");
  }
}
