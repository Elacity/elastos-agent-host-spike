import assert from "node:assert/strict";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, writeFileSync } from "node:fs";
import { join } from "node:path";

// Only these bounded observations may leave the private journey log.
const assertionValues = {
  create_http_ok: "boolean", create_token_cap: "number", create_request_id: "boolean",
  create_authority: "boolean", create_status: ["ok", "error"], create_run_id: "boolean",
  events_http_ok: "boolean", stop_create_terminal: "boolean", stop_cancel_http_ok: "boolean",
  stop_terminal_status: ["prepared", "running", "reconciling", "completed", "cancelled", "failed", "settlement_unknown"],
  stop_whole_engine_exit: "boolean", stop_runtime_unchanged: "boolean",
  engine_running_status: ["passed", "failed"], engine_stopped_status: ["passed", "failed"],
};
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

// Public proof uses fixed failure codes. Detailed browser errors belong to Home.
export function publicJourneyFailure(error, stage, subcheck) {
  const failure_stage = ["sign_in", "model_package_admission", "engine_absent_refusal", "installed_runtime_reply", "engine_box_observation", "memory_refusal", "finite_resource_lifecycle", "finite_home_recovery", "model_stop_get_different", "model_interrupted_get_retry"].includes(stage) ? stage : "journey";
  const failure = error?.message?.includes("ERR_BLOCKED_BY_RESPONSE") ? "frame_blocked" :
    error?.name === "TimeoutError" ? "timeout" :
    error?.name === "AssertionError" ? "assertion_failed" : "journey_failed";
  const checks = {
    model_package_admission: ["open_marketplace", "catalog", "model_detail", "get", "model_ready"],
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
  return { failure_stage, failure, ...(failure_check ? { failure_check } : {}), ...detail };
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
