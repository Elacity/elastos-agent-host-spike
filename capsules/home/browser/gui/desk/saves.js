// What the desktop writes down for the next time. One save travels at a time;
// what changes meanwhile waits, the newest of each part, and follows in one
// save. Nothing is given up while Home does not answer: it is sent again when
// Home is there.
//
// A page that closes, or that got no answer in time, sends the next save while
// the last may still arrive. So each part says which browser changed it and
// when, and Home does not put an earlier change of a browser over a later one
// (gateway_home_system.rs, is_earlier_home_change).
import "../words.js";

const LIMIT_MS = 30_000;
const AGAIN_MS = [1_000, 3_000, 10_000, 30_000];
// Home takes this much from a page that is closing.
const MOST_KEPT_ALIVE = 60_000;

export function createSaves({ send, person, browser, timers = window, log = console, now = Date.now }) {
  let under = 0;
  let waiting = null;
  let last = 0;
  let misses = 0;
  let timer = 0;

  // A computer's clock can be put back. A new change still counts as later than
  // what Home keeps.
  function follow(state) {
    for (const part of [state?.layout, state?.session, state?.recent_change, ...(state?.other_sessions || [])]) {
      if (Number.isSafeInteger(part?.saved?.at)) last = Math.max(last, part.saved.at);
    }
  }

  function flush({ closing = false } = {}) {
    timers.clearTimeout(timer);
    timer = 0;
    const parts = waiting;
    // Another person is signed in now: this change is not theirs to save.
    if (!parts || parts.person !== person()) {
      waiting = null;
      return;
    }
    if (under > 0 && !closing) return;
    waiting = null;
    under += 1;
    const body = JSON.stringify(parts.change);
    send(body, { keepalive: body.length < MOST_KEPT_ALIVE, signal: AbortSignal.timeout(LIMIT_MS) }).then((state) => {
      misses = 0;
      follow(state);
    }, (error) => {
      log.warn("home state save failed", error);
      // Home said no to this.
      if (error?.status >= 400 && error.status < 500) {
        misses = 0;
        return;
      }
      if (waiting && waiting.person !== parts.person) return;
      // What changed since then is newer and stays as it is.
      waiting = { person: parts.person, change: { ...parts.change, ...(waiting?.change || {}) } };
      timer = timers.setTimeout(flush, AGAIN_MS[Math.min(misses, AGAIN_MS.length - 1)]);
      misses += 1;
    }).finally(() => {
      under -= 1;
      if (waiting && !timer) flush();
    });
  }

  return {
    follow,
    save(patch) {
      const change = JSON.parse(JSON.stringify(patch));
      last = Math.max(now(), last + 1);
      const saved = { by: browser(), at: last };
      for (const part of [change.layout, change.session]) if (part) part.saved = saved;
      // A list of names holds it as one more text, which an earlier Home leaves out.
      change.recent_targets?.push(JSON.stringify({ saved }));
      const before = waiting?.person === person() ? waiting.change : {};
      waiting = { person: person(), change: { ...before, ...change } };
      if (!timer) flush();
    },
    // Home answers again, or the page closes: nothing is left to send it later.
    now: (options) => flush(options),
    waits: () => waiting !== null,
  };
}
