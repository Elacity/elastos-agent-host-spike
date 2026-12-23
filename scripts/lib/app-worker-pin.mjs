// Which process runs which app? Home names no process in its record, and it can
// also have a worker compile an app ahead of the next press. That one looks the
// same from outside and runs no app, so counting processes is no proof.
import assert from "node:assert/strict";

/** The processes of the running apps, one for each that Home records.
 *
 * `count` apps run. `look()` lists the worker processes, `recorded()` the ids
 * of the apps Home records as running, and `answer()` resolves once each of
 * them has answered a new press, and rejects when one does not. An app that
 * answers has a process. So when `count` processes are there, and `count` apps
 * answer, and the same processes are still the only ones, each of them runs one
 * of the apps. No other worker can stand in for one that was lost, however long
 * Home takes to record the loss. A worker beyond them has until `limit` to end. */
export async function pinnedWorkers({ count, why, named = [], limit, look, recorded, answer, sleep, clock = Date.now }) {
  const alive = (pids, now) => {
    for (const pid of pids) assert(now.includes(pid), `${why}: ${pid} is gone`);
  };
  const open = await recorded();
  assert.equal(open.length, count, `${why}: what Home records`);
  const deadline = clock() + limit;
  for (;;) {
    const pids = look();
    alive(named, pids);
    if (pids.length <= count) {
      assert.equal(pids.length, count, `${why}: ${pids}`);
      await answer();
      const after = look();
      alive(pids, after);
      if (after.length === count) {
        assert.deepEqual(await recorded(), open, `${why}: Home's record changed`);
        return pids;
      }
    }
    assert(clock() < deadline, `${why}: ${pids}`);
    await sleep(50);
  }
}
