// One window of a running app, drawn by Home wherever Home has a place for it:
// in a window of the desktop, beside the windows, or on a phone.
//
// Whoever has the place holds the window by these calls and knows nothing of
// how it is drawn:
//
//   mount(holder)     puts it there; with another holder it moves, as it is
//   update(news)      new facts from Home, such as a new launch
//   setVisible(on)    whether the person can see it
//   setActive(on)     whether it is the one that the person works in
//   resize()          its place has another size
//   focus()           gives the keyboard back to where it was in it
//   close()           finishes what the person wrote; false when it must stay
//   dispose()         ends everything that it began
//
// A page of its own took its timers, its listeners and its late answers away
// when it went. In Home's page they belong to a life, and end with it.
//
// A plain module without imports. Vendored by `just vendor-ui`.

const APP = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
// An app has few windows at a time, and each new one has a new number (screen/state.rs).
const LAST_WINDOW = 0xffff_ffff;

/** What begins with a drawing and ends with it, in one place. */
export function createLife() {
  const over = new AbortController();
  const ends = new Set();
  const life = {
    signal: over.signal,
    live: () => !over.signal.aborted,
    /** Calls `end` when this is over, or at once when it is. Gives what takes
        that back. */
    ends(end) {
      if (!life.live()) {
        end();
        return () => {};
      }
      const own = () => end();
      ends.add(own);
      return () => ends.delete(own);
    },
    listen(target, type, act, options = {}) {
      if (life.live()) target.addEventListener(type, act, { ...options, signal: over.signal });
    },
    after(ms, act) {
      if (!life.live()) return () => {};
      const timer = setTimeout(() => {
        forget();
        act();
      }, ms);
      const forget = life.ends(() => clearTimeout(timer));
      return () => {
        clearTimeout(timer);
        forget();
      };
    },
    every(ms, act) {
      if (!life.live()) return () => {};
      const timer = setInterval(act, ms);
      const forget = life.ends(() => clearInterval(timer));
      return () => {
        clearInterval(timer);
        forget();
      };
    },
    end() {
      if (!life.live()) return;
      over.abort();
      // What came last goes first. One that fails does not keep the others.
      for (const end of [...ends].reverse()) {
        try {
          end();
        } catch (error) {
          console.error("a part of this window did not end", error);
        }
      }
      ends.clear();
    },
  };
  return life;
}

let serial = 0;

/**
 * `draw({ app, run, window, name, life })` makes the window and gives its
 * parts: `root`, the element that stands in the holder, and what it does at
 * each of the calls above. `name` is for the names of elements: no other
 * window in the document has it.
 */
export function createMount({ app, run, window = 0 }, draw) {
  if (typeof app !== "string" || !APP.test(app) || typeof run !== "string" || run === ""
    || !Number.isInteger(window) || window < 0 || window > LAST_WINDOW) {
    throw new TypeError("not_a_window");
  }
  const life = createLife();
  const identity = Object.freeze({ app, run, window });
  const name = `app-${app.replaceAll(".", "-")}-${window}-${serial += 1}`;
  let parts = null;
  let closing = null;
  const now = { visible: false, active: false };
  const turn = (what, on, tell) => {
    if (!life.live() || now[what] === Boolean(on)) return;
    now[what] = Boolean(on);
    if (parts) tell(now[what]);
  };
  const mount = {
    identity,
    live: life.live,
    mount(holder) {
      if (!life.live()) return mount;
      if (parts) {
        if (parts.root.parentNode === holder) return mount;
        parts.leaves?.();
        holder.append(parts.root);
        parts.arrives?.();
        return mount;
      }
      parts = draw({ ...identity, name, life });
      // The place of a page may stand there already.
      if (parts.root.parentNode !== holder) holder.append(parts.root);
      parts.arrives?.();
      if (now.visible) parts.setVisible?.(true);
      if (now.active) parts.setActive?.(true);
      return mount;
    },
    update(news) {
      if (life.live()) parts?.update?.(news);
    },
    setVisible: (on) => turn("visible", on, (is) => parts.setVisible?.(is)),
    setActive: (on) => turn("active", on, (is) => parts.setActive?.(is)),
    resize() {
      if (life.live()) parts?.resize?.();
    },
    focus() {
      if (life.live()) parts?.focus?.();
    },
    /** Whether the window may go now. It asks once, however often one presses.
        What fails here keeps the window: nobody loses what they wrote. */
    close() {
      if (!life.live() || !parts?.close) return Promise.resolve(true);
      closing ??= Promise.resolve().then(() => parts.close())
        .then((goes) => goes !== false || !life.live(), (error) => {
          console.error("this window could not finish", error);
          return !life.live();
        })
        .finally(() => { closing = null; });
      return closing;
    },
    dispose() {
      if (!life.live()) return;
      life.end();
      parts?.root.remove();
      parts = null;
    },
  };
  return mount;
}
