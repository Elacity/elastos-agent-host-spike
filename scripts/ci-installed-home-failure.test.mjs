import assert from "node:assert/strict";
import test from "node:test";
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import * as journey from "./ci-installed-home-failure.mjs";

const { assertJourneyEqual, checkModelAvailability, journeyFailurePlace, observeModelRequests, publicJourneyFailure, showModelDetail } = journey;

test("model row, detail and Get waits identify the exact step and stop on unavailable models", async () => {
  const stage = "model_package_admission";
  for (const check of ["model_row_click", "model_detail", "get_visible", "get"]) {
    assert.deepEqual(publicJourneyFailure({ name: "TimeoutError" }, stage, check),
      { failure_stage: stage, failure: "timeout", failure_check: check });
  }
  for (const text of ["Models are unavailable. Check your connection and trusted catalog, then retry.",
    "No verified model is available. Ask your administrator to configure a trusted catalog.",
    "Models are not available right now."]) {
    assert.throws(() => checkModelAvailability(text), error => {
      assert.deepEqual(publicJourneyFailure(error, stage, "model_detail"),
        { failure_stage: stage, failure: "model_unavailable", failure_check: "model_detail" });
      return true;
    });
  }
  const checks = [];
  const row = {
    first() { return this; }, or() { return this; }, isVisible: async () => false,
    waitFor: async options => assert.equal(options.timeout, 30000),
    click: async options => assert(options.timeout > 0 && options.timeout <= 30000),
    evaluate: async (read, arg, options) => {
      assert.equal(options.timeout, 60000);
      return read({ parentElement: { innerText: "Models are unavailable. Check your connection and trusted catalog, then retry." } });
    },
  };
  await assert.rejects(showModelDetail({ locator: () => row, getByText: () => row }, "fixture", name => checks.push(name)),
    { message: "Marketplace cannot show the selected model." });
  assert.deepEqual(checks, ["model_row_click", "model_detail"]);
  checks.length = 0;
  await assert.rejects(showModelDetail({ locator: () => row, getByText: () => ({ isVisible: async () => true }) },
    "fixture", name => checks.push(name)), { message: "Marketplace cannot show the selected model." });
  assert.deepEqual(checks, ["model_row_click"]);
  for (const text of ["", "The download stopped before it finished. Retry.", "Available on this device. Model service unavailable."]) {
    checkModelAvailability(text);
  }
});

test("overlapping Marketplace reads report separate elapsed times without request data", t => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const page = new EventEmitter(), lines = [];
  assert.equal(typeof observeModelRequests, "function");
  let check = "open_marketplace";
  const stop = observeModelRequests(page, () => check, line => lines.push(line));
  const request = (route, app = "marketplace") => ({
    url: () => `https://home.invalid/api/capsules/${route}`,
    frame: () => ({ url: () => `https://home.invalid/apps/${app}/#home_token=private` }),
  });
  const catalog = request("catalog"), interfaces = request("interfaces"), get = request("interfaces/invoke");
  for (const other of [request("catalog", "assistant"), request("private"), request("private?#/api/capsules/catalog"),
    request("Catalog"), request("CATALOG"), request("catalogList"), request("catalogs"), request(""), request("."), request(".."),
    request("catalog", "Marketplace"), request("catalog", "marketplaces"), { url: () => "invalid" },
    { ...request("catalog"), serviceWorker: () => ({}) }]) {
    page.emit("request", other);
    page.emit("requestfinished", other);
  }
  const open = { ...request("catalog"), url: () => "http://[::1]/api/capsules/catalog?value=private#private" };
  page.emit("request", open);
  page.emit("requestfinished", open);
  check = "model_row_click";
  page.emit("request", catalog);
  now = 5;
  page.emit("request", interfaces);
  now = 25;
  page.emit("requestfinished", interfaces);
  now = 35000;
  page.emit("requestfailed", catalog);
  check = "get";
  page.emit("request", get);
  now += 100;
  page.emit("requestfinished", get);
  stop();
  assert.deepEqual(page.eventNames(), []);
  assert.deepEqual(lines, [
    "Marketplace phase=open request=catalog result=finished elapsed_ms=0",
    "Marketplace phase=detail request=interfaces result=finished elapsed_ms=20",
    "Marketplace phase=detail request=catalog result=failed elapsed_ms=35000",
    "Marketplace phase=get request=invoke result=finished elapsed_ms=100",
  ]);
});

test("Stop failures name the exact assertion and bounded observed values", () => {
  for (const [check, actual, expected] of [
    ["stop_terminal_status", "completed", "cancelled"],
    ["stop_create_terminal", true, false], ["stop_cancel_http_ok", false, true],
    ["stop_whole_engine_exit", false, true], ["stop_runtime_unchanged", false, true],
    ["create_token_cap", 16, 1024], ["create_http_ok", false, true],
    ["create_request_id", false, true], ["create_authority", false, true],
    ["create_status", "error", "ok"], ["create_run_id", false, true],
    ["events_http_ok", false, true], ["engine_running_status", "failed", "passed"],
    ["engine_stopped_status", "failed", "passed"],
    ["crash_terminal_status", "settlement_unknown", "failed"], ["crash_create_terminal", true, false],
    ["busy_terminal_status", "completed", "failed"], ["running_turn_status", "prepared", "running"],
    ["ended_turn_status", "failed", "completed"],
  ]) {
    assert.throws(() => assertJourneyEqual(check, actual, expected), error => {
      assert.deepEqual(publicJourneyFailure(error, "model_stop_get_different", "stop_real_stream"), {
        failure_stage: "model_stop_get_different", failure: "assertion_failed", failure_check: "stop_real_stream",
        failure_assertion: check, observed: actual, expected,
      });
      return true;
    });
    assertJourneyEqual(check, expected, expected);
  }
});

test("engine control failures print only a fixed reason", () => {
  const { publicEngineControlReason, engineControlFailureLine } = journey;
  assert.equal(typeof publicEngineControlReason, "function");
  assert.equal(typeof engineControlFailureLine, "function");
  for (const reason of ["no_engine", "engine_changed", "wrong_file", "wrong_owner", "engine_open", "control_failed"]) {
    assert.equal(publicEngineControlReason(reason), reason);
    assert.equal(engineControlFailureLine("engine_running", reason), `engine control engine_running ${reason}`);
    assert.equal(engineControlFailureLine("engine_stopped", reason), `engine control engine_stopped ${reason}`);
    const error = { name: "AssertionError", journeyAssertion: "engine_running_status",
      journeyActual: "failed", journeyExpected: "passed", engineControlReason: reason };
    assert.deepEqual(publicJourneyFailure(error, "model_stop_get_different", "stop_real_stream"), {
      failure_stage: "model_stop_get_different", failure: "assertion_failed", failure_check: "stop_real_stream",
      failure_assertion: "engine_running_status", observed: "failed", expected: "passed",
      engine_control_reason: reason,
    });
  }
  const secret = "home_token=fixture-secret /private/operator/home pid=103";
  for (const reason of [secret, "", "NO_ENGINE", "no_engine ", "engine_changed\n", { reason: "no_engine" }, ["no_engine"]]) {
    assert.equal(publicEngineControlReason(reason), "invalid");
    assert.equal(engineControlFailureLine("engine_running", reason), "engine control engine_running invalid");
    const failure = publicJourneyFailure({ name: "AssertionError", journeyAssertion: "engine_running_status",
      journeyActual: "failed", journeyExpected: "passed", engineControlReason: reason },
      "model_stop_get_different", "stop_real_stream");
    assert.equal(failure.engine_control_reason, "invalid");
    assert(!JSON.stringify(failure).includes("fixture-secret"));
    assert(!JSON.stringify(failure).includes("/private/operator"));
    assert(!JSON.stringify(failure).includes("pid=103"));
  }
});

test("assertion observations exclude tokens, arbitrary strings, objects and inherited names", () => {
  const secret = "home_token=fixture-secret\n/private/operator/home";
  for (const actual of [secret, { token: secret }, [secret], undefined, null, Infinity, -1, 1000001]) {
    assert.throws(() => assertJourneyEqual("create_token_cap", actual, 1024), error => {
      const failure = publicJourneyFailure(error, "model_stop_get_different", "stop_real_stream");
      assert.equal(failure.observed, "invalid");
      assert(!JSON.stringify(failure).includes(secret));
      return true;
    });
  }
  for (const check of [secret, "constructor", "__proto__", "toString"]) {
    const failure = publicJourneyFailure({ name: "AssertionError", journeyAssertion: check,
      journeyActual: secret, journeyExpected: secret }, "model_stop_get_different", "stop_real_stream");
    assert.equal(failure.failure_assertion, undefined);
  }
  const failure = publicJourneyFailure({ name: "AssertionError", journeyAssertion: "stop_terminal_status",
    journeyActual: secret, journeyExpected: secret }, "model_stop_get_different", "stop_real_stream");
  assert.equal(failure.observed, "invalid");
  assert.equal(failure.expected, "invalid");
});

test("public browser failure keeps launch authority and operator paths private", () => {
  const message = "frame.waitForURL: timeout at http://localhost:123/apps/marketplace/#home_token=fixture-secret\n/private/operator/home";
  const failure = publicJourneyFailure({ name: "TimeoutError", message, stack: message }, "model_package_admission");
  assert.deepEqual(failure, { failure_stage: "model_package_admission", failure: "timeout" });
  assert(!JSON.stringify(failure).includes("fixture-secret"));
  assert(!JSON.stringify(failure).includes("/private/operator"));
  assert.deepEqual(publicJourneyFailure({ name: "Error", message: message + " net::ERR_BLOCKED_BY_RESPONSE" }, "model_package_admission"),
    { failure_stage: "model_package_admission", failure: "frame_blocked" });
});

test("a failure names the journey lines it arose at and keeps the rest of the stack private", async () => {
  const { runInThisContext } = await import("node:vm");
  const { readFileSync } = await import("node:fs");
  const secret = "home_token=fixture-secret";
  // The shape of the lock step: a helper checks each answer, the step awaits the helper.
  const step = runInThisContext(`(assert => {
    const call = async () => {
      await null;
      assert.equal(423, 200, "${secret} /private/operator/home/file.json:77:1");
    };
    return async () => {
      await null;
      await call();
    };
  })`, { filename: "file:///private/operator/home/scripts/ci-installed-home-journey.mjs" })(assert);
  await assert.rejects(step(), error => {
    assert.deepEqual(publicJourneyFailure(error, "home_lock"), { failure_stage: "home_lock", failure: "assertion_failed" });
    assert.deepEqual(journeyFailurePlace(error),
      { failure_at: ["ci-installed-home-journey.mjs:4", "ci-installed-home-journey.mjs:8"] });
    return true;
  });
  const frame = file => `Error: x\n    at check (file:///private/operator/home/${file})`;
  for (const [file, places] of [
    ["ci-installed-home-navigation.mjs:12:5", ["ci-installed-home-navigation.mjs:12"]],
    ["ci-installed-home-model-stop.mjs:12:5", ["ci-installed-home-model-stop.mjs:12"]],
    [`${secret}.mjs:12:5`, undefined], ["ci-installed-home-journey.mjs.private:12:5", undefined],
    [`ci-installed-home-journey.mjs:${secret}`, undefined], ["ci-installed-home-journey.mjs:123456:5", undefined],
  ]) {
    assert.deepEqual(journeyFailurePlace({ stack: frame(file) }), places ? { failure_at: places } : {}, file);
  }
  const deep = `${frame("ci-installed-home-journey.mjs:9:1")}\n`.repeat(8);
  assert.equal(journeyFailurePlace({ stack: deep }).failure_at.length, 3);
  for (const error of [null, undefined, {}, { stack: secret }]) assert.deepEqual(journeyFailurePlace(error), {});
  // The journey adds the lines to its record and to the one line it prints.
  const journeySource = readFileSync(new URL("./ci-installed-home-journey.mjs", import.meta.url), "utf8");
  assert(journeySource.includes("const failure = { ...publicJourneyFailure(error, stage, subcheck), ...journeyFailurePlace(error) };"));
  assert.match(journeySource,
    /throw new Error\(`Installed Home journey failed: stage=.*\$\{failure\.failure_at \? ` at=\$\{failure\.failure_at\.join\("<"\)\}` : ""\}`\)/);
});

test("public failures accept only owned stages and fixed failure codes", () => {
  assert.deepEqual(publicJourneyFailure({ name: "AssertionError", message: "secret" }, "installed_runtime_reply"),
    { failure_stage: "installed_runtime_reply", failure: "assertion_failed" });
  assert.deepEqual(publicJourneyFailure({ name: "AssertionError", message: "secret" }, "engine_absent_refusal"),
    { failure_stage: "engine_absent_refusal", failure: "assertion_failed" });
  for (const stage of ["memory_refusal", "finite_resource_lifecycle", "finite_home_recovery"]) {
    assert.deepEqual(publicJourneyFailure({ name: "AssertionError", message: "secret" }, stage, "reply_display"),
      { failure_stage: stage, failure: "assertion_failed" });
  }
  assert.deepEqual(publicJourneyFailure({ name: "secret", message: "secret" }, "secret"),
    { failure_stage: "journey", failure: "journey_failed" });
  assert.deepEqual(publicJourneyFailure(null, null), { failure_stage: "journey", failure: "journey_failed" });
});

test("reply subchecks expose only fixed names while error details stay private", () => {
  const secret = "home_token=fixture-secret /private/operator/home";
  for (const subcheck of ["request_cap", "request_authority", "terminal_status", "terminal_output", "reply_display", "reply_bounds"]) {
    for (const name of ["AssertionError", "TimeoutError", "Error"]) {
      const failure = publicJourneyFailure({ name, message: secret, code: secret, stack: secret }, "installed_runtime_reply", subcheck);
      assert.equal(failure.failure_check, subcheck);
      assert.equal(failure.failure, { AssertionError: "assertion_failed", TimeoutError: "timeout", Error: "journey_failed" }[name]);
      assert(!JSON.stringify(failure).includes(secret));
      assert(!JSON.stringify(failure).includes("fixture-secret"));
      assert(!JSON.stringify(failure).includes("/private/operator"));
    }
  }
  assert.deepEqual(publicJourneyFailure({ name: "AssertionError", message: secret, code: "reply_display" }, "installed_runtime_reply", secret),
    { failure_stage: "installed_runtime_reply", failure: "assertion_failed" });
  assert.deepEqual(publicJourneyFailure({ name: "Error", message: secret }, secret, "reply_display"),
    { failure_stage: "journey", failure: "journey_failed" });
  assert.deepEqual(publicJourneyFailure({ name: "AssertionError", message: secret }, "engine_absent_refusal", "reply_display"),
    { failure_stage: "engine_absent_refusal", failure: "assertion_failed" });
});

test("lifecycle subchecks locate the blocked UI phase without disclosing launch authority", () => {
  const secret = "home_token=fixture-secret /private/operator/home";
  for (const subcheck of ["owner_configure", "contender_launch", "open_assistant", "contender_configure", "owner_start", "busy", "stop", "stop_recovery", "idle", "idle_recovery", "crash", "crash_recovery"]) {
    assert.deepEqual(publicJourneyFailure({ name: "TimeoutError", message: secret }, "finite_resource_lifecycle", subcheck),
      { failure_stage: "finite_resource_lifecycle", failure: "timeout", failure_check: subcheck });
  }
  for (const subcheck of [secret, "reply_display", "constructor", "toString", "__proto__"]) {
    assert.deepEqual(publicJourneyFailure({ name: "TimeoutError", message: secret }, "finite_resource_lifecycle", subcheck),
      { failure_stage: "finite_resource_lifecycle", failure: "timeout" });
  }
});

test("a failure names each stage that the journey can stand in", () => {
  const source = readFileSync(new URL("./ci-installed-home-journey.mjs", import.meta.url), "utf8");
  const stages = new Set(Array.from(source.matchAll(/\bstage = "([a-z_]+)"/g), found => found[1]));
  assert(stages.has("home_lock") && stages.has("journey"));
  for (const stage of stages) {
    assert.deepEqual(publicJourneyFailure({ name: "Error" }, stage, null), { failure_stage: stage, failure: "journey_failed" });
  }
});

test("model repair failures retain only the fixed journey phase", () => {
  const secret = "home_token=fixture-secret /private/operator/home";
  const stages = {
    model_stop_get_different: ["stop_real_stream", "get_other_model", "open_assistant", "other_model_reply"],
    model_interrupted_get_retry: ["fresh_get_precondition", "partial_get", "restarted_page_load", "restarted_home_ready", "restarted_signed_in",
      "restarted_desktop", "restarted_marketplace", "restarted_model_detail", "restarted_retry_text", "retry_retained_get"],
  };
  for (const [stage, checks] of Object.entries(stages)) {
    for (const check of checks) {
      assert.deepEqual(publicJourneyFailure({ name: "TimeoutError", message: secret }, stage, check),
        { failure_stage: stage, failure: "timeout", failure_check: check });
    }
    for (const check of [secret, "reply_display", "constructor", "__proto__"]) {
      assert.deepEqual(publicJourneyFailure({ name: "Error", message: secret }, stage, check),
        { failure_stage: stage, failure: "journey_failed" });
    }
  }
});

test("failure prints a bounded Home log tail and keeps raw lines private", async t => {
  const { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, unlinkSync, writeFileSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const { recordJourneyFailure } = await import("./ci-installed-home-failure.mjs");
  assert.equal(typeof recordJourneyFailure, "function", "journey failures must include the Home log tail");
  const home = mkdtempSync(join(tmpdir(), "journey test: "));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const runtime = join(home, "journey-runtime.private.log");
  const browser = join(home, "journey-browser.private.log");
  const secret = "home_token=fixture-secret /private/path #? 🔒";
  const events = [];
  const record = () => recordJourneyFailure(home, browser, new Error(secret), line => events.push(line));
  record();
  assert.equal(events.pop(), "Home log tail: unavailable");
  assert(readFileSync(browser, "utf8").includes(secret));
  assert.equal(statSync(browser).mode & 0o777, 0o600);
  writeFileSync(runtime, "");
  record();
  assert.equal(events.pop(), "Home log tail: empty");
  const lines = [
    "[gateway] Home is locked. Unlock Home to open protected files.",
    "[gateway] runtime gateway running; press Ctrl+C to stop",
    "[model-provider] local timing stage=engine_ready elapsed_ms=101",
    "[model-provider] local timing stage=run_failed elapsed_ms=102",
    "[model-provider] local timing stage=engine_failed elapsed_ms=103",
    "[model-provider] local timing stage=engine_timeout elapsed_ms=104",
    "[model-provider] local timing stage=run_timeout elapsed_ms=105",
    secret,
  ];
  writeFileSync(runtime, ["discarded", ...lines, ""].join("\n"));
  record();
  assert.deepEqual(events, ["Home log tail: home_locked gateway_running engine_ready run_failed engine_failed engine_timeout run_timeout private"]);
  const raw = readFileSync(browser, "utf8");
  assert(raw.endsWith(lines.join("\n")));
  assert(!raw.includes("discarded"));
  events.length = 0;
  writeFileSync(runtime, "x".repeat(4097));
  record();
  assert.equal(events.pop(), "Home log tail: truncated");
  assert(!readFileSync(browser, "utf8").includes("x".repeat(4096)));
  writeFileSync(runtime, "x".repeat(4096));
  record();
  assert.equal(events.pop(), "Home log tail: private");
  assert(readFileSync(browser, "utf8").endsWith("x".repeat(4096)));
  writeFileSync(runtime, "x".repeat(4096) + "\n" + lines[2] + " " + secret + "\n" + lines[1]);
  record();
  assert.equal(events.pop(), "Home log tail: private gateway_running");
  const other = join(home, "other");
  mkdirSync(other);
  const link = join(other, "journey-runtime.private.log");
  symlinkSync(runtime, link);
  // Refuse the link before open, including on platforms without O_NOFOLLOW.
  const { default: fs } = await import("node:fs");
  const { syncBuiltinESMExports } = await import("node:module");
  const opens = t.mock.method(fs, "openSync");
  syncBuiltinESMExports();
  try {
    recordJourneyFailure(other, browser, new Error(secret), line => events.push(line));
    assert.equal(opens.mock.calls.some(call => call.arguments[0] === link), false);
  } finally {
    opens.mock.restore();
    syncBuiltinESMExports();
  }
  assert.deepEqual(events, ["Home log tail: unavailable"]);
  unlinkSync(runtime);
  mkdirSync(runtime);
  record();
  assert.equal(events.pop(), "Home log tail: unavailable");
  recordJourneyFailure(home, home, new Error(secret), line => events.push(line));
  assert.equal(events.pop(), "Home log tail: unavailable", "unwritable diagnostics preserve the journey failure");
});
