// The turns on their way to the view, one after the other. What happens while
// one is under way goes with the next, so the view hears everything in its
// order and never twice.

const MOST = 256;
// Home takes 512 KiB in one turn. A larger number of facts and the kept desktop
// go one after the other.
const MOST_BYTES = 480 * 1024;
const AGAIN_MS = 250;
// A view that starts takes a few seconds on a small computer.
const MOST_TRIES = 120;
// A person did something so recently that leaving or locking can be theirs.
// The computer's clock can be put back, so this is counted without it.
const PERSON_MS = 10_000;
const MOST_PRESSES = 64;

export function createTurns({ send, timers, lost = () => {}, log = console, now: clock = () => performance.now() }) {
  let last = 0;
  let waiting = [];
  let under = null;
  // A window waiting for a close result cannot ask again until it hears one.
  const missedCloses = new Map();
  // The view can take nothing before `begin`: it has to hear first who is here.
  let run = 0;
  // What Home or an app asked to open, until a scene shows that the view heard it.
  // Nobody asks a second time. A window that goes on is asked for by `begin`.
  let asks = [];
  const isAsk = ({ asked }) => Boolean(asked) && !asked.start?.kept;
  // The view ended, and Home starts it again. The turn under way waits for `begin`.
  let begins = false;
  const byHand = (entry) => Boolean(entry.did) && !entry.did.over && !entry.did.passed;
  // The turns in which a person did something, and when. A number means
  // nothing any more when the counting starts again.
  const presses = new Map();
  // The last turn that a scene has shown. A view that ends before that takes
  // along what a person did later.
  let shown = 0;
  const unseen = () => [...presses.keys()].some((turn) => turn > shown);

  // What goes next: as much as one turn holds, and always something.
  function next() {
    let size = 0;
    const end = waiting.findIndex((entry, at) => {
      size += new TextEncoder().encode(JSON.stringify(entry)).length;
      return at > 0 && (at >= MOST || size > MOST_BYTES);
    });
    return waiting.splice(0, end < 0 ? waiting.length : end);
  }

  async function flush() {
    if (run === 0 || under || waiting.length === 0) return;
    const now = run;
    last += 1;
    under = { turn: last, told: next() };
    // A recovery notice on its own gets one attempt, not another retry period.
    const recovery = under.told.every(item => missedCloses.get(item.content?.id) === item);
    asks.push(...under.told.filter(isAsk).map((entry) => ({ turn: last, entry })));
    for (let tries = 0; ; tries += 1) {
      const answer = await send(under).catch(() => ({ ok: false, again: true }));
      if (now !== run) return;
      if (answer?.ok) {
        if (missedCloses.size) {
          for (const { content } of under.told) {
            if (["gone", "stays", "unsaved"].includes(content?.now)) missedCloses.delete(content.id);
          }
          for (const notice of missedCloses.values()) if (!waiting.includes(notice)) waiting.push(notice);
        }
        break;
      }
      if (answer?.begins) {
        begins = true;
        // The new view hears nothing of what a person did here, and they hear that.
        if (unseen()) lost();
        return;
      }
      if (!answer?.again || tries >= MOST_TRIES || recovery) {
        log.warn("the desktop did not hear what happened", under.turn);
        asks = asks.filter(({ turn }) => turn !== under.turn);
        // Give Close back to the person. If even that fails, wait for a
        // successful turn. Never repeat a press or a launch from this turn.
        // A fresh result can precede a replay for the same window in this turn.
        const replays = new Set(missedCloses.values());
        for (const event of under.told) {
          const { id, now } = event.content || {};
          if (["gone", "stays", "unsaved"].includes(now) && !replays.has(event)) {
            const queued = waiting.indexOf(missedCloses.get(id));
            if (queued >= 0) waiting.splice(queued, 1);
            const notice = { content: { id, now: now === "unsaved" ? "unsaved" : "stays" } };
            missedCloses.set(id, notice);
            waiting.push(notice);
          }
        }
        // What a person did there is not done, and they hear it.
        if (under.told.some(byHand)) lost();
        presses.delete(under.turn);
        break;
      }
      await new Promise((resolve) => { timers.setTimeout(resolve, AGAIN_MS); });
      if (now !== run) return;
    }
    under = null;
    void flush();
  }

  // Facts and the size of the screen: only the newest one counts.
  const REPLACED = ["facts", "screen"];

  return {
    // The turn that these go with.
    tell(told) {
      for (const entry of told) {
        const kind = REPLACED.find((name) => Object.hasOwn(entry, name));
        const before = kind ? waiting.findIndex((other) => Object.hasOwn(other, kind)) : -1;
        // At the first turn their order counts: the view needs both before it
        // can take what was kept.
        if (before >= 0 && !waiting.some((other) => Object.hasOwn(other, "kept"))) waiting.splice(before, 1);
        waiting.push(entry);
      }
      if (begins && told.some(byHand)) lost();
      const turn = last + 1;
      if (told.some(byHand)) presses.set(turn, clock());
      while (presses.size > MOST_PRESSES) presses.delete(presses.keys().next().value);
      // At the end of this task, so that what belongs together goes together.
      queueMicrotask(() => void flush());
      return turn;
    },
    // The last turn in which a person did something.
    newest: () => [...presses.keys()].pop() ?? 0,
    // Whether a person did something a moment ago in this turn.
    byPerson: (turn) => clock() - (presses.get(turn) ?? -Infinity) < PERSON_MS,
    // A scene of this turn is there.
    heard(turn) {
      shown = Math.max(shown, turn);
      asks = asks.filter((ask) => ask.turn > turn);
    },
    // A view that knows nothing starts to count from the beginning, with `first`.
    // What was asked for and not heard goes along behind it.
    begin(first = []) {
      const unheard = [...asks.map(({ entry }) => entry), ...waiting.filter(isAsk)];
      // Once `begins` was there, the person knows.
      if (run > 0 && !begins && unseen()) lost();
      run += 1;
      last = 0;
      shown = 0;
      begins = false;
      presses.clear();
      waiting = [];
      missedCloses.clear();
      under = null;
      asks = [];
      this.tell([...first, ...unheard]);
    },
  };
}
