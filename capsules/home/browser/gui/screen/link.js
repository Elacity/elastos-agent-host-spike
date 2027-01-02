// The way from this page to the running app. The page holds the launch token
// of one app; Home checks it with every request.

import "../words.js";
export class Refused extends Error {
  constructor(why, said, status = 0) {
    super(said || say("home-gui.home_could_not_do_this"));
    this.why = why;
    this.status = status;
  }
}

async function answerOf(response) {
  if (response.ok) return response;
  const text = await response.text().catch(() => "");
  let said = {};
  try {
    said = JSON.parse(text);
  } catch {
    said = { said: response.status < 500 ? text : "" };
  }
  throw new Refused(said.why || "unavailable", said.said, response.status);
}

/** `signal` ends what the window still reads. What a person did goes to Home
    all the same. */
export function createLink({ app, run, token, signal: over, fetch = globalThis.fetch.bind(globalThis) }) {
  let homeToken = token;
  /** Ends with either of the two. By hand: one browser does not end a request
      whose signal it made of two by itself. */
  const until = (own) => {
    if (!own || !over) return own || over;
    const either = new AbortController();
    for (const signal of [own, over]) {
      if (signal.aborted) either.abort();
      else signal.addEventListener("abort", () => either.abort(), { once: true, signal: either.signal });
    }
    return either.signal;
  };
  // Only the launch of this app counts, wherever this stands. In Home's own page
  // the browser would send the sign-in of the person along.
  const base = `/api/apps/${encodeURIComponent(app)}/screen/`;
  const send = (part, query, options = {}) => {
    const search = new URLSearchParams({ run, ...query });
    const headers = { "x-elastos-home-token": homeToken };
    if (options.body !== undefined) headers["content-type"] = "application/json";
    return fetch(`${base}${part}?${search}`, { cache: "no-store", credentials: "omit", ...options, headers })
      .then(answerOf);
  };
  const post = (part, body, query = {}, signal = undefined) =>
    send(part, query, { method: "POST", body: JSON.stringify(body), signal }).then((answer) => answer.json());
  return {
    setToken(value) {
      homeToken = value;
    },
    /** `front`: the person works in this window. `looks`: they can see it.
        `inFront`: it is the one in front of them. `now`: do not wait for news. */
    view: (after, { window = 0, front = false, looks = false, inFront = false, now = false, signal } = {}) =>
      send("view", { after, window, now: now || after === 0, ...(front ? { front } : {}), ...(looks ? { looks } : {}), ...(inFront ? { in_front: true } : {}) }, { signal: until(signal) })
        .then((answer) => answer.json()),
    say: (says, signal) => post("say", says, {}, signal),
    picture: (kind, name) => send("picture", { [kind]: name }, { signal: over }).then((answer) => answer.blob()),
    upload: (file) => post("upload", file),
    part: (file, from, bytes) =>
      send("part", { file, from }, { method: "POST", body: bytes }).then(() => undefined),
    dropUpload: (file) =>
      send("part", { file, from: 0, drop: true }, { method: "POST", body: "" }).catch(() => undefined),
    give: (given) => post("give", given),
    browse: (directory, start = 0) =>
      send("browse", { directory, start }, { signal: over }).then((answer) => answer.json()),
    answer: (said) => post("answer", said),
    download: (save, from) => send("download", { save, from }, { signal: over }).then((answer) => answer.arrayBuffer()),
    media: (window, id, signal) => send("media", { window, id }, { signal: until(signal) }),
    /** One word to the service that makes this picture, for this run. */
    service: (picture, message) =>
      fetch(`/api/apps/${encodeURIComponent(app)}/picture`, {
        method: "POST", cache: "no-store", credentials: "omit", body: JSON.stringify({ run, picture, message }),
        headers: { "x-elastos-home-token": homeToken, "content-type": "application/json" },
      }).then(answerOf).then((answer) => answer.json()),
  };
}

const CHOICE = /^(rows_chosen|chosen|toggled|slid|page_shown|typed)$/;
const PRESS = /^(pressed|row_pressed|row_opened|confirmed|form_sent|dropped_on)$/;
const does = (said, kind) => kind.test(Object.keys((said.did || said.repeat)?.what || {})[0]);
export const isPress = (what) => does({ did: { what } }, PRESS);

/** Events in the order they happened, one request at a time. The newest move
    of a pointer stands for the ones before it. A press counts for what was
    chosen before it. So it waits for the answer about that, and when Home did
    not take the choice, the press does not go either, unless the same control
    had another choice since. */
export function createSayer(link, { refused = () => {} } = {}) {
  const waiting = [];
  let sending = null;
  let over = null;
  let since = 0;
  // How many waited when somebody let go.
  let before = 0;
  const chose = ({ said }) => does(said, CHOICE);
  const control = ({ said }) => {
    const { window, what } = said.did || said.repeat;
    return JSON.stringify([window, ...Object.entries(what).map(([name, [id]]) => [name, id])]);
  };
  /** `bad`: the controls whose last choice Home did not take. */
  function drop(count, bad) {
    waiting.unshift(...waiting.splice(0, count).filter((entry) => {
      if (chose(entry)) bad.delete(control(entry));
      if (!bad.size || !does(entry.said, PRESS)) return true;
      const error = new Refused("conflict", say("home-gui.that_changed_just_now"));
      entry.reject(error);
      refused(error);
    }));
  }
  function next() {
    let count = 0;
    for (let chose = false; count < Math.min(waiting.length, 64); count += 1) {
      const { said } = waiting[count];
      if (chose && does(said, PRESS)) break;
      chose ||= does(said, CHOICE);
    }
    return waiting.splice(0, count);
  }
  const replaceable = (said) => {
    const pointer = said.did?.what?.pointer;
    return pointer?.[1]?.kind === "move" ? `pointer:${pointer[0]}`
      : said.did?.what?.pad ? `pad:${said.did.what.pad[0]}` : "";
  };
  async function flush() {
    while (waiting.length > 0) {
      const batch = next();
      const bad = new Set();
      let answers;
      over = new AbortController();
      since = performance.now();
      try {
        answers = await link.say(batch.map((entry) => entry.said), over.signal);
      } catch (why) {
        // Nobody knows whether Home has it: no Refused. 410: they know, so no page says it.
        const error = over.signal.aborted
          ? Object.assign(new Error(say("home-gui.home_could_not_do_this")), { status: 410 }) : why;
        for (const entry of batch) entry.reject(error);
        refused(error);
        for (const entry of batch.filter(chose)) bad.add(control(entry));
        drop(over.signal.aborted ? before : waiting.length, bad);
        continue;
      }
      batch.forEach((entry, place) => {
        const answer = answers[place] || {};
        if (chose(entry)) bad[answer.refused ? "add" : "delete"](control(entry));
        if (answer.refused) {
          const error = new Refused(answer.refused.why, answer.refused.said);
          entry.reject(error);
          // A control that left the screen meanwhile is nothing to report.
          if (error.why !== "conflict") refused(error);
        } else entry.resolve(answer.ok);
      });
      drop(waiting.length, bad);
    }
    sending = null;
  }
  return {
    say(said) {
      const kind = replaceable(said);
      const last = waiting.at(-1);
      if (kind && last && replaceable(last.said) === kind) {
        last.said = said;
        return last.promise;
      }
      const entry = { said };
      entry.promise = new Promise((resolve, reject) => {
        entry.resolve = resolve;
        entry.reject = reject;
      });
      entry.promise.catch(() => {});
      waiting.push(entry);
      sending ??= Promise.resolve().then(flush);
      return entry.promise;
    },
    /** Somebody wants to leave. What Home has not answered for so long does not
        hold them any more; without this they would wait behind it. */
    letGo() {
      if (performance.now() - since <= 7_500) return;
      before = waiting.length;
      over?.abort();
    },
    idle: () => sending || Promise.resolve(),
  };
}
