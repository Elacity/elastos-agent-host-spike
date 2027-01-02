import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { longestAnswer } from "./ci-installed-home-apps.mjs";
import { crashInstalledModelRun, promptUntilBoxObserved, waitBehindModelRun, stopInstalledModelRun, stopRunningModelTurn } from "./ci-installed-home-model-stop.mjs";

function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
}

const element = (selector, id) => selector === `[data-id="${id}"]`;
const late = message => Object.assign(new Error(message), { name: "TimeoutError" });

function fixture({ holdSettlement = false, status = "cancelled" } = {}) {
  const calls = [], terminal = deferred(), clicked = deferred();
  let settled;
  const settle = value => { settled ??= value; terminal.resolve({ status: settled, terminal_at_ms: Date.now() }); };
  const owner = { run: { run_id: "run:fixture", status: "running", terminal_at_ms: null }, terminal: terminal.promise };
  const assistant = {
    locator: selector => ({
      first() { return this; },
      count: async () => element(selector, "turn-note") && settled === "cancelled" ? 1 : 0,
      innerText: async () => "Stopped.",
      click: async () => {
        assert(element(selector, "stop"));
        calls.push("click_stop");
        if (!holdSettlement) settle(status); // A completed run keeps its terminal result.
        clicked.resolve();
      },
      waitFor: async ({ state }) => {
        assert(element(selector, "stop") && state === "hidden");
        calls.push("room_free");
      },
    }),
  };
  return {
    assistant, owner, calls, clicked: clicked.promise, settle,
    startTurn: async () => { calls.push("accepted"); return owner; },
    runStatus: async () => settled ?? "running",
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
  assert.deepEqual(app.calls, ["accepted", "engine_running", "click_stop", "room_free", "engine_stopped", "room_free"]);
});

test("Stop does not bind the engine after the accepted run has already ended", async () => {
  const app = fixture();
  app.owner.run.terminal_at_ms = Date.now();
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
  assert(!app.calls.includes("room_free"));
  app.settle("cancelled");
  await stopping;
  assert.deepEqual(app.calls.slice(-3), ["room_free", "engine_stopped", "room_free"]);
});

test("a pressed Stop still requires the exact cancelled terminal", async () => {
  const app = fixture({ status: "failed" });
  await assert.rejects(stopInstalledModelRun(app), error => error.journeyAssertion === "stop_terminal_status"
    && error.journeyActual === "failed" && error.journeyExpected === "cancelled");
  assert(!app.calls.includes("engine_stopped"));
});

// One Home with one engine and a small model. `ends[n]` names the moment at
// which the model ends its answer in turn n by itself; without a name it writes
// on until somebody stops it.
function smallModelHome(ends = [], { crashed = { status: "failed", error: { message: "model backend transport was interrupted" } } } = {}) {
  const calls = [], lines = [], shown = [], turns = [];
  let engine = null, engines = 0;
  const running = () => turns.find(turn => turn.status === "running");
  const settle = (turn, final) => { turn.status = final.status; turn.end(final); };
  // The gap between two steps of the check: the model may end here.
  const moment = name => {
    const turn = running();
    if (turn && ends[turn.number - 1] === name) settle(turn, { status: "completed", output: {}, error: null });
  };
  const begin = kind => {
    engine ??= { engine_pid: 100 + ++engines, alive: true };
    const { promise, resolve } = deferred();
    const turn = { number: turns.length + 1, kind, status: "running", end: resolve, terminal: promise };
    turn.run = { run_id: `run:${turn.number}`, status: "running", terminal_at_ms: null };
    turns.push(turn);
    calls.push(kind);
    return turn;
  };
  const home = {
    calls, lines, shown, turns, settle, running,
    print: line => lines.push(line),
    visibleFailure: async message => { shown.push(message); },
    startTurn: async () => {
      assert(!running(), "a new turn begins only after the last one ended");
      return begin("turn");
    },
    runStatus: async turn => { moment("before status"); calls.push(`status:${turn.status}`); return turn.status; },
    resourceAction: async action => {
      moment(`before ${action}`);
      calls.push(action);
      if (action === "engine_running") { assert(engine?.alive); return { engine_pid: engine.engine_pid }; }
      if (action === "crash_engine") {
        assert(engine?.alive, "the observer kills only the engine it selected");
        engine.alive = false;
        if (running()) settle(running(), crashed);
        return {};
      }
      assert.equal(action, "engine_stopped");
      assert(!engine.alive, "an unused engine stays for a minute");
      engine = null;
      return {};
    },
  };
  return home;
}

const missed = (label, round) => `${label} check, round ${round} of 3: the model ended its answer first, so this round has no result.`;
const never = label => `${label} check failed: in 3 rounds the model always ended its answer first, so no running turn was ever reached.`;

test("the crash hits a turn that runs, and that turn says so", async () => {
  const home = smallModelHome();
  const { turn, engine, final, rounds } = await crashInstalledModelRun(home);
  assert.deepEqual([turn, engine, final.status, rounds], [home.turns[0], { engine_pid: 101 }, "failed", 1]);
  assert.deepEqual(home.calls, ["turn", "engine_running", "status:running", "crash_engine", "engine_stopped"]);
  // The person reads Home's sentence, and not the words of the service.
  const { "server.the_connection_to_the_model_broke_off": sentence } = JSON.parse(readFileSync(new URL("../words/en/server.json", import.meta.url), "utf8"));
  assert.deepEqual(home.shown, [sentence]);
  assert.deepEqual(home.lines, []);
});

test("an answer that ended between Home's last word and the crash is no result: a new turn is crashed", async () => {
  const home = smallModelHome(["before crash_engine"]);
  const { turn, engine, final, rounds } = await crashInstalledModelRun(home);
  assert.equal(home.turns[0].status, "completed");
  assert.deepEqual([turn, engine, final.status, rounds], [home.turns[1], { engine_pid: 102 }, "failed", 2]);
  const round = ["turn", "engine_running", "status:running", "crash_engine", "engine_stopped"];
  assert.deepEqual(home.calls, [...round, ...round]);
  assert.equal(home.shown.length, 1);
  assert.deepEqual(home.lines, [missed("Crash", 1)]);
});

test("an answer that ended before Home's last word is not crashed", async () => {
  const home = smallModelHome(["before engine_running", "before status"]);
  assert.equal((await crashInstalledModelRun(home)).rounds, 3);
  assert.deepEqual(home.calls, ["turn", "engine_running", "status:completed", "turn", "engine_running", "status:completed",
    "turn", "engine_running", "status:running", "crash_engine", "engine_stopped"]);
  assert.deepEqual(home.lines, [missed("Crash", 1), missed("Crash", 2)]);
});

test("a crash that never reaches a running turn fails with a clear sentence", async () => {
  const home = smallModelHome(Array(9).fill("before crash_engine"));
  await assert.rejects(crashInstalledModelRun(home), { name: "AssertionError", message: never("Crash") });
  assert.equal(home.turns.length, 3);
  assert.deepEqual(home.shown, []);
  assert.deepEqual(home.lines, [1, 2, 3].map(round => missed("Crash", round)).concat(never("Crash")));
});

test("a crashed turn passes only with its own end and today's message", async () => {
  for (const [crashed, failure] of [
    [{ status: "settlement_unknown", error: { message: "model backend transport was interrupted" } }, { journeyAssertion: "crash_terminal_status", journeyActual: "settlement_unknown" }],
    [{ status: "cancelled", error: { message: "Model run was cancelled." } }, { journeyAssertion: "crash_terminal_status", journeyActual: "cancelled" }],
    [{ status: "failed", error: { message: "model backend returned invalid data" } }, { actual: "model backend returned invalid data" }],
    [{ status: "failed", error: null }, { actual: undefined }],
  ]) {
    const home = smallModelHome([], { crashed });
    await assert.rejects(crashInstalledModelRun(home), { name: "AssertionError", ...failure });
    assert.equal(home.turns.length, 1, "a fault is never tried again");
    assert.deepEqual(home.shown, []);
  }
});

test("a turn that failed by itself is a fault, not a crash and not another round", async () => {
  for (const status of ["failed", "cancelled", "settlement_unknown", "reconciling"]) {
    const home = smallModelHome();
    const start = home.startTurn;
    home.startTurn = async () => {
      const turn = await start();
      home.settle(turn, { status, error: { message: "model backend transport was interrupted" } });
      return turn;
    };
    await assert.rejects(crashInstalledModelRun(home), { journeyAssertion: "running_turn_status", journeyActual: status });
    assert.equal(home.turns.length, 1);
    assert(!home.calls.includes("crash_engine"));
  }
});

// The room of that Home: Stop is there while a turn runs, and below the conversation stands how it ended.
// `after` is how many milliseconds a turn went on after the press.
function stoppingHome(ends, { after = 0, ignoresStop = false, says } = {}) {
  const home = smallModelHome(ends);
  let stopped = false;
  home.assistant = {
    locator: selector => ({
      first() { return this; },
      count: async () => element(selector, "turn-note") && stopped ? 1 : 0,
      innerText: async () => "Stopped.",
      click: async () => {
        assert(element(selector, "stop"));
        const turn = home.running(), end = ends[turn?.number - 1];
        if (turn && end === "before click") home.settle(turn, { status: "completed" });
        if (!home.running()) throw late("no Stop in the room");
        const completes = end === "before cancel" || ignoresStop;
        home.settle(turn, { status: completes ? "completed" : "cancelled", terminal_at_ms: Date.now() + after });
        stopped = says ?? !completes;
      },
      waitFor: async ({ state }) => { assert(element(selector, "stop") && state === "hidden"); },
    }),
  };
  return home;
}

test("Stop takes a new turn when the model ended its answer first", async () => {
  for (const end of ["before status", "before click", "before cancel"]) {
    const home = stoppingHome([end]);
    const { turn, final, rounds } = await stopRunningModelTurn(home);
    assert.deepEqual([home.turns.map(row => row.status), turn, final.status, rounds],
      [["completed", "cancelled"], home.turns[1], "cancelled", 2], end);
    assert.deepEqual(home.lines, [missed("Stop", 1)]);
  }
});

test("Stop looks up the engine of each turn it begins", async () => {
  const home = stoppingHome(["before cancel"]);
  await stopRunningModelTurn({ ...home, bindEngine: () => home.resourceAction("engine_running") });
  assert.deepEqual(home.calls, ["turn", "engine_running", "status:running", "turn", "engine_running", "status:running"]);
});

test("a Stop that never reaches a running turn fails with a clear sentence", async () => {
  const home = stoppingHome(Array(9).fill("before cancel"));
  await assert.rejects(stopRunningModelTurn(home), { name: "AssertionError", message: never("Stop") });
  assert.equal(home.turns.length, 3);
  assert.equal(home.lines.at(-1), never("Stop"));
});

test("a Stop that does nothing while the answer is written to its end is a fault at once", async () => {
  const home = stoppingHome([], { ignoresStop: true, after: 6000 });
  await assert.rejects(stopRunningModelTurn(home), { journeyAssertion: "stop_terminal_status", journeyActual: "completed", journeyExpected: "cancelled" });
  assert.equal(home.turns.length, 1);
});

test("a room that says Stopped of a whole answer, or keeps silent about a stopped one, is a fault at once", async () => {
  for (const [options, observed] of [[{ ignoresStop: true, says: true }, true], [{ says: false }, false]]) {
    const home = stoppingHome([], options);
    await assert.rejects(stopRunningModelTurn(home), { journeyAssertion: "stop_is_said", journeyActual: observed, journeyExpected: !observed });
    assert.equal(home.turns.length, 1);
  }
});

test("a room without Stop is a fault while the turn did not complete", async () => {
  const home = stoppingHome([]);
  home.assistant.locator = () => ({ click: async () => {
    home.settle(home.running(), { status: "failed", error: null });
    throw late("no Stop in the room");
  } });
  await assert.rejects(stopRunningModelTurn(home), { name: "TimeoutError" });
  assert.equal(home.turns.length, 1);
});

// A second window asks while the first turn runs. Its question waits until Stop,
// or is answered once the first turn has ended.
function contendedHome(ends, { takesBoth = false } = {}) {
  const home = smallModelHome(ends);
  const status = home.runStatus;
  home.startOwner = home.startTurn;
  home.startContender = async () => {
    const owner = home.running();
    if (owner && ends[owner.number - 1] === "before contender") home.settle(owner, { status: "completed" });
    const busy = home.running() && !takesBoth;
    home.calls.push(busy ? "in line" : "taken");
    let settle;
    const terminal = new Promise(done => { settle = done; });
    if (!busy) settle({ status: "completed", output: {}, error: null });
    home.stopWaiting = () => settle({ status: "cancelled", output: null, error: { code: "cancelled" } });
    home.waits = busy;
    return { run: { run_id: "run:contender", terminal_at_ms: null }, terminal };
  };
  home.runStatus = status;
  home.contenderAssistant = {
    locator: selector => ({
      getByText: (says, options) => {
        assert(element(selector, "turn-note") && options.exact && says === "Another answer is running. Yours starts when it ends.");
        return { first: () => ({ waitFor: async ({ timeout }) => {
          assert(timeout > 0);
          if (home.waits) return void home.calls.push("waits");
          await new Promise((_, never) => setImmediate(() => never(late("it never waited"))));
        } }) };
      },
      click: async () => { home.calls.push("stops waiting"); assert(element(selector, "stop")); home.stopWaiting(); },
      waitFor: async ({ state }) => { home.calls.push("can ask"); assert(element(selector, "stop") && state === "hidden"); },
    }),
  };
  return home;
}

test("Busy takes a new first turn when the model ended its answer before the second one asked", async () => {
  const home = contendedHome(["before status", "before contender"]);
  const { owner, final, rounds } = await waitBehindModelRun(home);
  assert.deepEqual([owner, final.status, rounds], [home.turns[2], "cancelled", 3]);
  assert.deepEqual(home.calls, ["turn", "status:completed", "turn", "status:running", "taken", "status:completed",
    "turn", "status:running", "in line", "waits", "stops waiting", "can ask"]);
  assert.deepEqual(home.lines, [missed("Busy", 1), missed("Busy", 2)]);
});

test("a second turn taken beside a running one is a fault at once", async () => {
  const home = contendedHome([], { takesBoth: true });
  await assert.rejects(waitBehindModelRun(home), { journeyAssertion: "busy_terminal_status", journeyActual: "completed", journeyExpected: "cancelled" });
  assert.equal(home.turns.length, 1);
});

test("a second turn that Home refuses beside a running one is a fault", async () => {
  const home = contendedHome([]);
  const ask = home.startContender;
  home.startContender = async () => ({ ...await ask(), terminal: Promise.resolve({ status: "failed", error: { code: "model_busy" } }) });
  await assert.rejects(waitBehindModelRun(home), { journeyAssertion: "busy_terminal_status", journeyActual: "failed", journeyExpected: "cancelled" });
});

test("a Busy check without a running first turn fails with a clear sentence", async () => {
  const home = contendedHome(Array(9).fill("before contender"));
  await assert.rejects(waitBehindModelRun(home), { name: "AssertionError", message: never("Busy") });
  assert.equal(home.turns.length, 3);
  assert.deepEqual(home.shown, []);
});

test("Settings are opened a second time only once the conversation is back", async () => {
  // Home answers a press a moment later, and closes a menu whose button stands in another page by then.
  let shows = "conversation", menu = false, cap = "16";
  const calls = [];
  const on = (page, act) => ({ click: async () => { assert.equal(shows, page); act(); }, first() { return this; } });
  const buttons = {
    More: on("conversation", () => { menu = true; }),
    Back: { click: async () => { calls.push("back"); shows = "leaving"; } },
  };
  const room = {
    getByRole: (role, { name }) => {
      if (role === "button") return String(name).includes("More") ? buttons.More : buttons.Back;
      if (role === "menuitem") return { click: async () => { assert(menu, "the menu is open"); menu = false; shows = "settings"; } };
      if (role === "tab") return { click: async () => {} };
      assert.equal(role, "textbox");
      return { waitFor: async ({ state }) => { assert.equal(state, "visible"); shows = "conversation"; calls.push("there"); } };
    },
    getByLabel: () => ({ fill: async value => { cap = value; }, press: async () => {}, inputValue: async () => cap }),
  };
  await longestAnswer(room, 1024);
  assert.deepEqual(calls, ["back", "there", "back", "there"]);
});

test("the installed journey leaves the order of these checks to the functions tested here", () => {
  const journey = readFileSync(new URL("./ci-installed-home-journey.mjs", import.meta.url), "utf8");
  for (const name of ["crashInstalledModelRun", "waitBehindModelRun", "stopRunningModelTurn", "stopInstalledModelRun", "promptUntilBoxObserved"]) {
    assert.equal(journey.split(`await ${name}({`).length, 2, name);
  }
  for (const own of ['"crash_engine"', "stopButton", '"model_busy"']) assert(!journey.includes(own), own);
});

function observation({ doneAfter, status = "completed" }) {
  let sent = 0, waits = 0;
  const lines = [];
  return {
    lines,
    counts: () => ({ sent, waits }),
    run: maxTurns => promptUntilBoxObserved({
      print: line => lines.push(line),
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
  assert.deepEqual(never.lines, ["Box check failed: 3 longer prompts ended and the engine's box was never read while a prompt was running."]);
  await assert.rejects(observation({ doneAfter: 1, status: "failed" }).run(3), /longer prompt completes/);
});
