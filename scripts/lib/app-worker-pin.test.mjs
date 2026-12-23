import assert from "node:assert/strict";
import { test } from "node:test";
import { pinnedWorkers } from "./app-worker-pin.mjs";

// One machine: workers by number, each running an app or only preparing one.
// Home records a lost app `lag` later. `at` changes something at the nth look.
function machine(workers, { lag = 10_000, at = {} } = {}) {
  const state = { time: 0, looks: 0, workers: new Map(Object.entries(workers).map(([pid, app]) => [Number(pid), app])), lost: new Map() };
  const apps = new Set([...state.workers.values()].filter(Boolean));
  state.kill = pid => {
    if (state.workers.get(pid)) state.lost.set(state.workers.get(pid), state.time);
    state.workers.delete(pid);
  };
  return { state, ports: {
    limit: 30_000, clock: () => state.time, sleep: async ms => { state.time += ms; },
    look: () => { const seen = [...state.workers.keys()]; at[++state.looks]?.(state); return seen; },
    recorded: async () => [...apps].filter(app => !(state.lost.get(app) + lag <= state.time)).sort(),
  } };
}

test("each running app has its process, and a preparing worker may end meanwhile", async () => {
  const { state, ports } = machine({ 10: "owner", 11: "guest", 12: null }, { at: { 5: s => s.kill(12) } });
  assert.deepEqual(await pinnedWorkers({ count: 2, why: "both", named: [10], ...ports }), [10, 11]);
  assert(state.time >= 11_000, "a loss would be on record by now");
});

test("a preparing worker does not stand in for an app that is lost right after the first look", async () => {
  for (const preparing of [9, 12]) {
    // It stays: Home's record tells.
    const stays = machine({ 10: "owner", [preparing]: null }, { at: { 1: s => s.kill(10) } });
    await assert.rejects(pinnedWorkers({ count: 1, why: "only the owner's", ...stays.ports }), /Home's record changed/);
    // It ends before Home records the loss: the process that was counted is gone.
    const ends = machine({ 10: "owner", [preparing]: null }, { at: { 1: s => s.kill(10), 20: s => s.kill(preparing) } });
    await assert.rejects(pinnedWorkers({ count: 1, why: "only the owner's", ...ends.ports }), new RegExp(`${preparing} is gone`));
    assert.deepEqual(await ends.ports.recorded(), ["owner"], "Home has not recorded it yet");
  }
});

test("an app that is lost while its process is watched is missed", async () => {
  const { ports } = machine({ 10: "owner", 11: "guest" }, { at: { 7: s => { s.kill(11); s.workers.set(12, null); } } });
  await assert.rejects(pinnedWorkers({ count: 2, why: "both", ...ports }), /both: 11 is gone/);
});

test("a worker that starts meanwhile must be gone before the count holds", async () => {
  const { state, ports } = machine({ 10: "owner" }, { at: { 50: s => s.workers.set(12, null), 70: s => s.kill(12) } });
  assert.deepEqual(await pinnedWorkers({ count: 1, why: "one", ...ports }), [10]);
  assert(state.looks > 70);
});

test("processes that are all known already need no wait", async () => {
  const { state, ports } = machine({ 10: "owner" });
  assert.deepEqual(await pinnedWorkers({ count: 1, why: "kept", named: [10], ...ports }), [10]);
  assert.equal(state.time, 0);
});

test("refused: a named process that is gone, a worker too many that stays, a wrong record", async () => {
  await assert.rejects(pinnedWorkers({ count: 1, why: "kept", named: [9], ...machine({ 10: "owner" }).ports }), /kept: 9 is gone/);
  await assert.rejects(pinnedWorkers({ count: 1, why: "one", ...machine({ 10: "owner", 12: null }).ports }), /one: 10,12/);
  await assert.rejects(pinnedWorkers({ count: 1, why: "one", ...machine({ 10: "owner", 11: "guest" }).ports }), /what Home records/);
  await assert.rejects(pinnedWorkers({ count: 1, why: "one", ...machine({}).ports }), /what Home records/);
});
