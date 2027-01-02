// Home's page between the desktop's sealed view and the surface that draws it.
// It passes scenes one way and turns the other way, with the Home session that
// only this page has. It reads nothing but their numbers: the Runtime checks
// both against the closed interface (docs/HOME_DESK.md).

const MOST_BYTES = 512 * 1024;
// Three reads in a row without a view, two seconds apart: it has ended.
const MISSES = 3;
const PAUSE_MS = 2000;
const READ_MS = 5000;
// A view shows one scene for each turn. While it owes none, it is only looked
// at now and then, to notice that it has ended.
const REST_MS = 10_000;
// A hidden page follows a late scene as long as what a person asked for is
// still taken.
const FOLLOW_MS = 10_000;

/** `document`: while its page is hidden, a view that owes nothing, that gave
    no scene, or whose scene is late for long, is left alone. */
export function createDeskRelay({ fetch, token, post, ended, timers, document = null }) {
  let shown = null;
  document?.addEventListener?.("visibilitychange", () => {
    if (!document.hidden && shown?.rests) shown.wake();
  });

  const headers = () => ({ "x-elastos-home-token": token() });
  const url = (query) => `/api/apps/home/desk?${new URLSearchParams(query)}`;

  async function read(now) {
    while (shown === now) {
      if (now.told === now.seen) await rest(now);
      if (shown !== now) return;
      const turn = now.told;
      let answer = null;
      try {
        answer = await fetch(url({ app: now.app, page: now.page, after: String(now.revision) }), {
          headers: headers(), cache: "no-store", signal: AbortSignal.any
            ? AbortSignal.any([now.stop.signal, AbortSignal.timeout(READ_MS)]) : now.stop.signal,
        });
      } catch {
        if (shown !== now) return;
        // Home does not answer. That is not the end of the view.
        await again(now, turn);
        continue;
      }
      if (shown !== now) return;
      if (answer.status === 200) {
        const revision = Number(answer.headers.get("x-elastos-desk-revision"));
        const scene = await answer.json().catch(() => null);
        if (shown !== now) return;
        if (Number.isSafeInteger(revision) && revision > 0 && scene) {
          Object.assign(now, { revision, seen: scene.turn, misses: 0 });
          unfollow(now);
          post({ type: "home:desk-scene", scene });
          continue;
        }
      } else if (answer.status === 204) {
        now.misses = 0;
        await later(now, turn);
        continue;
      } else if (answer.status === 401 || answer.status === 403 || answer.status === 423) {
        // Signed out or locked. Home's page shows that by itself, and takes the
        // desktop away when it stays so. A changed passphrase locks for a moment,
        // and then a turn is still due here.
        await again(now, turn);
        continue;
      }
      now.misses += 1;
      if (now.misses >= MISSES && document?.hidden) {
        // A view that ended while nobody looked is found when the page is shown.
        now.misses = MISSES - 1;
        await unseen(now);
        continue;
      }
      if (now.misses >= MISSES) {
        shown = null;
        ended(now.app);
        return;
      }
      await again(now, turn);
    }
  }

  // Before a read that gave no scene is tried again. A page that nobody sees
  // waits until it is shown, or until a new turn is told.
  async function again(now, turn) {
    if (!document?.hidden) await pause(now);
    if (document?.hidden && now.told === turn && shown === now) await unseen(now);
  }

  // Before another read for a scene that is late. A page that nobody sees
  // follows the turn for a while, and then waits until it is shown, or until
  // a new turn is told.
  async function later(now, turn) {
    if (!document?.hidden || now.told === now.seen || now.told !== turn) return;
    if (now.followed !== turn) {
      unfollow(now);
      now.followed = turn;
      now.limit = timers.setTimeout(() => { now.late = true; }, FOLLOW_MS);
    }
    if (now.late) await unseen(now);
  }

  function unfollow(now) {
    timers.clearTimeout(now.limit);
    Object.assign(now, { followed: null, limit: null, late: false });
  }

  // A page that nobody sees waits until it is shown, or until a turn is told.
  async function rest(now) {
    if (!document?.hidden) {
      await pause(now, REST_MS);
      if (!document?.hidden || now.told !== now.seen || shown !== now) return;
    }
    await unseen(now);
  }

  function unseen(now) {
    return new Promise((resolve) => {
      now.rests = true;
      now.wake = () => {
        now.rests = false;
        now.wake = () => {};
        resolve();
      };
    });
  }

  // Until the time is over, or a turn is told, or it is not shown any more.
  const pause = (now, ms = PAUSE_MS) => new Promise((resolve) => {
    const go = () => {
      timers.clearTimeout(timer);
      now.wake = () => {};
      resolve();
    };
    const timer = timers.setTimeout(go, ms);
    now.wake = go;
  });

  return {
    // A view that runs. Its scenes go to the surface from now on.
    show(app) {
      this.hide();
      // This page among the tabs of the person. Every tab has its own desktop.
      const page = globalThis.crypto.randomUUID();
      shown = { app, page, revision: 0, told: 0, seen: 0, misses: 0, stop: new AbortController(), wake() {} };
      void read(shown);
    },
    hide() {
      const now = shown;
      shown = null;
      if (now) unfollow(now);
      now?.stop.abort();
      now?.wake();
    },
    // One turn from the surface. The surface sends the next one after the
    // answer, so turns arrive in their order.
    async tell(turn) {
      const now = shown;
      if (!now) return { ok: false, again: false };
      const body = JSON.stringify({ home_desk: { ...turn, page: now.page } });
      if (new TextEncoder().encode(body).length > MOST_BYTES) return { ok: false, again: false };
      // The scene is waited for while the turn is on its way.
      now.told = turn.turn;
      now.wake();
      try {
        const answer = await fetch(url({ app: now.app }), {
          method: "POST",
          headers: { ...headers(), "content-type": "application/json" },
          body,
          signal: AbortSignal.timeout(READ_MS),
        });
        // A view that is just starting takes it a moment later.
        return { ok: answer.status === 204, again: [409, 423, 503].includes(answer.status) };
      } catch {
        return { ok: false, again: true };
      }
    },
  };
}
