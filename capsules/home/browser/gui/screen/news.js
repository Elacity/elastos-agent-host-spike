// One question to Home for the news of all windows of a page.
//
// A look that waits for news keeps one of the about six lines that a browser
// has to Home. With a look for each window, and a few pictures that move, no
// line was left for what the person did next. So one question waits for all of
// them, and names the runs that have something new. Those look then: the window
// in front at once, the others one after the other.
//
//   const news = createNews({ ask });
//   `ask(waits, signal)` gets [{ app, run, token, after, looks, inFront }] and gives the places
//   in this list that have news, or an empty list after a while.

const NOTHING_MS = 1_000;

export function createNews({ ask }) {
  // The windows that wait: what each has seen, and who hears of news.
  const waits = new Set();
  let stop = null;
  let running = false;

  async function go() {
    running = true;
    // Those that come at the same moment go along with the first question.
    await Promise.resolve();
    while (waits.size > 0) {
      const all = [...waits];
      const own = stop = new AbortController();
      const since = Date.now();
      try {
        const newer = await ask(all.map(({ app, run, token, after, looks, inFront }) =>
          ({ app, run, token, after, looks: Boolean(looks?.()), inFront: Boolean(inFront?.()) })), own.signal);
        for (const at of newer) {
          if (waits.delete(all[at])) all[at].resolve();
        }
        // A Home that does not wait is not asked again and again.
        if (newer.length === 0 && Date.now() - since < NOTHING_MS && !own.signal.aborted) {
          await Promise.race([new Promise((resolve) => setTimeout(resolve, NOTHING_MS)),
            new Promise((resolve) => own.signal.addEventListener("abort", resolve, { once: true }))]);
        }
      } catch (error) {
        if (own.signal.aborted) continue;
        // Each window looks for itself, and hears there why this did not work.
        console.warn("the question for news did not come through", error?.message);
        for (const one of all) if (waits.delete(one)) one.resolve();
      }
    }
    running = false;
  }

  function until(wait, signal) {
    return new Promise((resolve, reject) => {
      const own = { ...wait, resolve, reject };
      waits.add(own);
      signal?.addEventListener("abort", () => {
        if (!waits.delete(own)) return;
        stop?.abort();
        reject(signal.reason);
      }, { once: true });
      if (running) stop?.abort();
      else void go();
    });
  }

  // Windows behind that have news, one look after the other.
  const line = [];
  let looking = false;
  function next() {
    if (looking || line.length === 0) return;
    looking = true;
    line.shift().go().finally(() => {
      looking = false;
      next();
    });
  }
  return {
    /** The next look of a window: `look()` runs when there is something to see. */
    async look({ app, run, token, after, front, looks, inFront, signal }, look) {
      if (after > 0) await until({ app, run, token, after, looks, inFront }, signal);
      signal?.throwIfAborted();
      if (front()) return look();
      return new Promise((resolve, reject) => {
        line.push({ front, go: () => Promise.resolve().then(() => {
          signal?.throwIfAborted();
          return look();
        }).then(resolve, reject) });
        next();
      });
    },
    /** The person sees other windows now, or works in another one, and the
        question says which. */
    changed() {
      stop?.abort();
    },
    /** The person came to another window. When it waits in the line, it does not
        wait for the others any more. */
    came() {
      for (const one of line.filter(({ front }) => front())) {
        line.splice(line.indexOf(one), 1);
        void one.go();
      }
    },
  };
}

/** The question itself, from Home's own page with Home's own launch. */
export const askForNews = ({ token, fetch = globalThis.fetch.bind(globalThis) }) => async (waits, signal) => {
  const answer = await fetch("/api/apps/home/screen-news", {
    method: "POST", cache: "no-store", signal,
    headers: { "content-type": "application/json", "x-elastos-home-token": token() },
    body: JSON.stringify(waits.map(({ app, run, token: launch, after, looks, inFront }) => ({ app, app_token: launch, run, after, looks, in_front: inFront }))),
  });
  if (!answer.ok) throw new Error(String(answer.status));
  return (await answer.json()).newer;
};
