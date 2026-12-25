import assert from "node:assert/strict";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, writeFileSync } from "node:fs";
import { join } from "node:path";

// Only these bounded observations may leave the private journey log.
const turnStates = ["prepared", "running", "reconciling", "completed", "cancelled", "failed", "settlement_unknown"];
const assertionValues = {
  create_http_ok: "boolean", create_token_cap: "number", create_request_id: "boolean",
  create_authority: "boolean", create_status: ["ok", "error"], create_run_id: "boolean",
  events_http_ok: "boolean", stop_create_terminal: "boolean", stop_cancel_http_ok: "boolean",
  stop_terminal_status: turnStates, crash_terminal_status: turnStates, busy_terminal_status: turnStates,
  running_turn_status: turnStates, ended_turn_status: turnStates, crash_create_terminal: "boolean",
  stop_whole_engine_exit: "boolean", stop_runtime_unchanged: "boolean",
  engine_running_status: ["passed", "failed"], engine_stopped_status: ["passed", "failed"],
};
const engineControlReasons = ["no_engine", "engine_changed", "wrong_file", "wrong_owner", "engine_open", "control_failed"];
export function publicEngineControlReason(reason) {
  return engineControlReasons.includes(reason) ? reason : "invalid";
}
export function engineControlFailureLine(action, reason) {
  const stage = action === "engine_stopped" ? "engine_stopped" : "engine_running";
  return `engine control ${stage} ${publicEngineControlReason(reason)}`;
}
function safeObservation(check, value) {
  const type = Object.hasOwn(assertionValues, check) ? assertionValues[check] : null;
  if (type === "boolean" && typeof value === "boolean") return value;
  if (type === "number" && Number.isSafeInteger(value) && value >= 0 && value <= 1000000) return value;
  if (Array.isArray(type) && type.includes(value)) return value;
  return "invalid";
}
export function assertJourneyEqual(check, actual, expected) {
  assert(Object.hasOwn(assertionValues, check), "fixed journey assertion required");
  try { assert.equal(actual, expected); }
  catch (error) {
    error.journeyAssertion = check;
    error.journeyActual = safeObservation(check, actual);
    error.journeyExpected = safeObservation(check, expected);
    throw error;
  }
}

class ModelUnavailable extends Error {}

export function checkModelAvailability(text) {
  if (text.includes("Models are unavailable.") || text.includes("No verified model is available.") ||
      text.includes("Models are not available right now.")) {
    throw new ModelUnavailable("Marketplace cannot show the selected model.");
  }
}

// The Marketplace detail reads the model each time it opens (Refresh shows only
// after a failed read), so reopening it is the fresh read.
export async function showModelDetail(marketplace, modelCid, setCheck = () => {}) {
  setCheck("model_row_click");
  const close = marketplace.locator('[data-action="close-detail"]').first();
  if (await close.isVisible()) await close.click();
  const row = marketplace.locator(`[data-action="model-detail"][data-app="model:${modelCid}"]`);
  const missing = "Models are not available right now.";
  const unavailable = marketplace.getByText(missing, { exact: true });
  const deadline = performance.now() + 30000;
  await row.or(unavailable).first().waitFor({ state: "visible", timeout: 30000 });
  if (await unavailable.isVisible()) checkModelAvailability(missing);
  await row.click({ timeout: Math.max(1, Math.ceil(deadline - performance.now())) });
  setCheck("model_detail");
  // The controller stops its two reads at 35 s, inside this 60 s detail wait.
  // On failure it renders Refresh in place of Get. The empty success status is hidden.
  const status = marketplace.locator('#detail-modal.active [data-model-management] li[role="status"]:not(:has-text("Loading models…"))');
  checkModelAvailability(await status.evaluate(node => node.parentElement.innerText, null, { timeout: 60000 }));
}

// One timestamp per live Playwright request. Retain neither requests nor bodies.
export function observeModelRequests(page, currentCheck, print = console.log) {
  const starts = new WeakMap();
  const start = request => {
    const url = URL.parse(request.url())?.pathname;
    const route = url === "/api/capsules/catalog" ? "catalog" :
      url === "/api/capsules/interfaces" ? "interfaces" :
      url === "/api/capsules/interfaces/invoke" ? "invoke" : null;
    if (!route || request.serviceWorker?.() || !URL.parse(request.frame().url())?.pathname.startsWith("/apps/marketplace/")) return;
    const check = currentCheck();
    const phase = ["model_row_click", "model_detail", "get_visible"].includes(check) ? "detail" :
      check === "get" ? "get" : "open";
    starts.set(request, { route, phase, time: performance.now() });
  };
  const end = result => request => {
    const record = starts.get(request);
    if (!record) return;
    starts.delete(request);
    print(`Marketplace phase=${record.phase} request=${record.route} result=${result} elapsed_ms=${Math.round(performance.now() - record.time)}`);
  };
  const finished = end("finished"), failed = end("failed");
  page.on("request", start);
  page.on("requestfinished", finished);
  page.on("requestfailed", failed);
  return () => {
    page.off("request", start);
    page.off("requestfinished", finished);
    page.off("requestfailed", failed);
  };
}

// Where a failure arose: the failed line, then the lines that called it. Only
// the names of the journey's own files and line numbers leave the stack.
export function journeyFailurePlace(error) {
  const places = [];
  for (const line of String(error?.stack ?? "").split("\n")) {
    const place = /^\s+at .*\/(ci-installed-home-(?:journey|navigation|model-stop)\.mjs:[1-9][0-9]{0,4}):[0-9]+\)?$/.exec(line);
    if (place) places.push(place[1]);
  }
  return places.length ? { failure_at: places.slice(0, 3) } : {};
}

// Public proof uses fixed failure codes. Detailed browser errors belong to Home.
export function publicJourneyFailure(error, stage, subcheck) {
  const failure_stage = ["sign_in", "home_lock", "model_package_admission", "engine_absent_refusal", "installed_runtime_reply", "engine_box_observation", "memory_refusal", "finite_resource_lifecycle", "finite_home_recovery", "model_stop_get_different", "model_interrupted_get_retry"].includes(stage) ? stage : "journey";
  const failure = error instanceof ModelUnavailable ? "model_unavailable" :
    error?.message?.includes("ERR_BLOCKED_BY_RESPONSE") ? "frame_blocked" :
    error?.name === "TimeoutError" ? "timeout" :
    error?.name === "AssertionError" ? "assertion_failed" : "journey_failed";
  const checks = {
    model_package_admission: ["open_marketplace", "catalog", "model_row_click", "model_detail", "get_visible", "get", "model_ready"],
    engine_absent_refusal: ["first_refusal", "retry", "retry_refusal", "open_assistant", "composer"],
    installed_runtime_reply: ["open_assistant", "room", "request_cap", "request_authority", "terminal_status", "terminal_output", "reply_display", "reply_bounds"],
    finite_resource_lifecycle: ["owner_configure", "contender_launch", "open_assistant", "contender_configure", "owner_start", "busy", "stop", "stop_recovery", "idle", "idle_recovery", "crash", "crash_recovery"],
    model_stop_get_different: ["stop_real_stream", "get_other_model", "open_assistant", "other_model_reply"],
    model_interrupted_get_retry: ["fresh_get_precondition", "partial_get", "restarted_page_load", "restarted_home_ready", "restarted_signed_in",
      "restarted_desktop", "restarted_marketplace", "restarted_model_detail", "restarted_retry_text", "retry_retained_get"],
  };
  const failure_check = checks[failure_stage]?.includes(subcheck) ? subcheck : null;
  const check = error?.journeyAssertion;
  const detail = failure === "assertion_failed" && Object.hasOwn(assertionValues, check) ? {
    failure_assertion: check,
    observed: safeObservation(check, error.journeyActual),
    expected: safeObservation(check, error.journeyExpected),
  } : {};
  const reason = ["engine_running_status", "engine_stopped_status"].includes(check) && error?.engineControlReason != null
    ? { engine_control_reason: publicEngineControlReason(error.engineControlReason) } : {};
  return { failure_stage, failure, ...(failure_check ? { failure_check } : {}), ...detail, ...reason };
}

// The Python runner sets HOME to the isolated fixture for every journey.
// Keep the text beside the browser stack. CI gets only fixed event names.
function publicLogEvent(line) {
  if (line === "[gateway] Home is locked. Unlock Home to open protected files.") return "home_locked";
  if (line === "[gateway] runtime gateway running; press Ctrl+C to stop") return "gateway_running";
  const timing = /^\[model-provider\] local timing stage=(engine_ready|engine_failed|engine_timeout|run_failed|run_timeout) elapsed_ms=[0-9]{1,10}$/.exec(line);
  return timing?.[1] ?? "private";
}

function homeLogTail(home) {
  const path = join(home, "journey-runtime.private.log");
  // Windows lacks O_NOFOLLOW. Keep the atomic open flags where available.
  if (!lstatSync(path).isFile()) return { summary: "unavailable" };
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile()) return { summary: "unavailable" };
    const bytes = Buffer.alloc(4096);
    const start = Math.max(0, stat.size - bytes.length);
    const count = readSync(fd, bytes, 0, bytes.length, start);
    const lines = bytes.toString("utf8", 0, count).split(/\r?\n/);
    if (start) lines.shift(); // Discard a partial first record.
    if (lines.at(-1) === "") lines.pop();
    if (!lines.length) return { summary: start ? "truncated" : "empty" };
    const tail = lines.slice(-8);
    return { summary: tail.map(publicLogEvent).join(" "), text: tail.join("\n") };
  } finally {
    closeSync(fd);
  }
}

export function recordJourneyFailure(home, path, error, print = console.error) {
  let tail;
  try { tail = homeLogTail(home); }
  catch { tail = { summary: "unavailable" }; }
  print(`Home log tail: ${tail.summary}`);
  try {
    writeFileSync(path, `${error?.stack ?? error}\nHome log tail:\n${tail.text ?? tail.summary}`, { mode: 0o600 });
  } catch { /* Preserve the original journey failure even if the disk is full. */ }
}
