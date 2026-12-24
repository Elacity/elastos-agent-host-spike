// Which process runs which app? Home names no process in its record, and it can
// also have a worker compile an app ahead of the next press. That one looks the
// same from outside and runs no app, so counting processes once is no proof.
import assert from "node:assert/strict";

// Home records a lost app within 10 seconds. After one more, its record is true.
export const RECORDED_BY_MS = 11000;

/** The processes of the running apps, one for each that Home records.
 *
 * `count` apps run, and `named` are processes already known to run one.
 * `look()` lists the worker processes, `recorded()` the ids of the apps Home
 * records as running. A worker beyond the apps' own has until `limit` to end.
 * Then the same processes must be there, and Home must record the same apps,
 * until a loss would be on record: another worker cannot stand in for one that
 * was lost. Where every process is already known, there is nothing to wait for. */
export async function pinnedWorkers({ count, why, named = [], limit, look, recorded, sleep, clock = Date.now }) {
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
      let now = pids;
      const known = clock() + (named.length === count ? 0 : RECORDED_BY_MS);
      while (clock() < known) {
        await sleep(200);
        now = look();
        alive(pids, now);
      }
      assert.deepEqual(await recorded(), open, `${why}: Home's record changed`);
      if (now.length === count) return pids;
    }
    assert(clock() < deadline, `${why}: ${pids}`);
    await sleep(50);
  }
}
