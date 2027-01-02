// Long text. Home holds it; this page shows it, sends each change to the place
// where it was made, and takes over what the app writes meanwhile.
import "../words.js";
import { Refused } from "./link.js";
import { command, focusedBy, make } from "./words.js";

const encoder = new TextEncoder();
const bytes = (text) => encoder.encode(text).length;
const MOST = 1024 * 1024;

/** The one place where two texts differ, in letters of the old one. */
export function difference(old, now) {
  let from = 0;
  const shorter = Math.min(old.length, now.length);
  while (from < shorter && old.charCodeAt(from) === now.charCodeAt(from)) from += 1;
  // Not inside a pair that makes one character.
  if (from > 0 && /[\uD800-\uDBFF]/.test(old[from - 1] || now[from - 1])) from -= 1;
  let end = 0;
  while (end < shorter - from && old.charCodeAt(old.length - 1 - end) === now.charCodeAt(now.length - 1 - end)) end += 1;
  if (end > 0 && /[\uDC00-\uDFFF]/.test(old[old.length - end])) end -= 1;
  return { from, to: old.length - end, text: now.slice(from, now.length - end) };
}

/** Where a place is after a change that was made before it. */
export function moved(place, { from, to, text }) {
  if (place <= from) return place;
  if (place >= to) return place - (to - from) + text.length;
  return from + text.length;
}

/** Letters of a text by its bytes, for a list of places in rising order. */
export function lettersAt(text, places) {
  const found = [];
  let at = 0;
  let letter = 0;
  for (const place of places) {
    while (at < place && letter < text.length) {
      const point = text.codePointAt(letter);
      at += point < 0x80 ? 1 : point < 0x800 ? 2 : point < 0x10000 ? 3 : 4;
      letter += point < 0x10000 ? 1 : 2;
    }
    found.push(letter);
  }
  return found;
}

export function createEditor(tools) {
  const root = make("div", "s-editor");
  const label = make("label", "s-label");
  const box = make("div", "s-editor-box");
  const under = make("div", "s-editor-marks", { "aria-hidden": "true" });
  const area = make("textarea", "s-editor-area", { spellcheck: "true" });
  const note = make("p", "s-problem", { role: "alert" });
  note.hidden = true;
  box.append(under, area);
  root.append(label, box, note);
  let id = "";
  // What Home has, as far as this page knows, and its revision.
  let held = "";
  let revision = 0;
  let marks = [];
  let sending = false;
  let going = Promise.resolve();
  // The last text that was not too long.
  let fits = "";
  // A writing aid makes one word of several keys. Until it is done nothing may
  // change the text under its hands, so what comes meanwhile waits.
  let making = null;
  let tries = 0;
  // Where the person was when they left for another window.
  let rests = null;
  // What the app wrote while a change of the person was on its way.
  let late = null;
  // A change whose reply did not arrive: retried with the same id so Home stores it once.
  let pending = null;
  let editSeq = 0;
  const nextEdit = () => globalThis.crypto?.randomUUID?.() || `e-${Date.now()}-${++editSeq}`;
  let tabs = false;
  let told = "";
  let selecting = 0;

  function paintMarks() {
    if (marks.length === 0) {
      under.replaceChildren();
      return;
    }
    const text = area.value;
    const sorted = [...marks].sort((a, b) => a.from - b.from);
    const letters = lettersAt(text, sorted.flatMap((mark) => [mark.from, Math.max(mark.from, mark.to)])
      .map((place, at, all) => Math.max(place, all[at - 1] ?? 0)));
    const parts = [];
    let done = 0;
    sorted.forEach((mark, at) => {
      const from = Math.max(done, letters[at * 2]);
      const to = Math.max(from, letters[at * 2 + 1]);
      parts.push(document.createTextNode(text.slice(done, from)));
      const own = make("mark", `s-tone-${mark.tone}`);
      own.textContent = text.slice(from, to);
      parts.push(own);
      done = to;
    });
    parts.push(document.createTextNode(`${text.slice(done)}\n`));
    under.replaceChildren(...parts);
  }

  /** Shows a text of Home's without moving the person's place in it. */
  function take(text) {
    if (area.value === text) return;
    const change = difference(area.value, text);
    const places = [area.selectionStart, area.selectionEnd].map((place) => moved(place, change));
    const top = area.scrollTop;
    area.value = text;
    fits = text;
    select(places);
    area.scrollTop = top;
  }

  function select(places) {
    if (focusedBy(area) === area) area.setSelectionRange(...places);
    // In one browser this would take the keyboard, so it waits for the person.
    else rests = places;
  }

  const free = () => !sending && !making && !area.readOnly;
  /** Brings to Home what it does not have yet. */
  function send() {
    if (free()) going = bringAll();
    return going;
  }
  async function bringAll() {
    sending = true;
    let retrying = Boolean(pending);
    try {
      while (pending || area.value !== held) {
        if (!pending) {
          const now = area.value;
          const change = difference(held, now);
          const from = bytes(held.slice(0, change.from));
          const to = from + bytes(held.slice(change.from, change.to));
          pending = { id, seen: revision, from, to, text: change.text, edit: nextEdit(), now };
        }
        const { now, ...step } = pending;
        const answer = await tools.wrote(step);
        await making?.done;
        pending = null;
        retrying = false;
        const given = answer.again || answer;
        revision = given.revision;
        if (given.text === undefined) held = now;
        // The app changed the text too. With `again` this change is not in it.
        else join(answer.again ? held : now, given.text);
      }
      note.hidden = true;
    } catch (error) {
      // A refusal of a retry says nothing about the first write.
      if (!retrying && error instanceof Refused && (error.status === 0 || [400, 401, 403, 404, 409, 410].includes(error.status))) {
        pending = null;
      }
      // Nothing is lost: the text stays here and goes with the next key.
      note.textContent = say("home-gui.message_your_text_is_still_here", { message: say.again(error.message) });
      note.hidden = false;
      // The window is gone, so there is no next key.
      if (tries > 0 && ![401, 403, 404, 410].includes(error.status)) {
        tries -= 1;
        setTimeout(send, 2_000);
      }
    } finally {
      sending = false;
    }
    if (late && !pending) bring(late);
  }

  /** Home's text became `text`. What the person wrote after `base`, the last
      text that both have, goes on in it. */
  function join(base, text) {
    const mine = difference(base, area.value);
    const theirs = difference(base, text);
    const [from, to] = [mine.from, mine.to].map((place) => moved(place, theirs));
    held = text;
    take(text.slice(0, from) + mine.text + text.slice(to));
  }

  /** What the app wrote, marked or chose. */
  function bring(text) {
    if (sending || making || pending) {
      // Whether the change that is on its way is in this text already, only
      // the answer to it tells.
      late = { ...late, ...text };
      return;
    }
    late = null;
    marks = text.marks;
    if (text.revision > revision || (revision === 0 && held === "")) {
      revision = text.revision;
      join(held, text.text);
      if (area.value !== held) send();
    }
    if (text.select) {
      select(lettersAt(area.value, text.select));
    }
    paintMarks();
  }

  area.addEventListener("input", () => {
    if (area.value.length * 3 > MOST && bytes(area.value) > MOST) {
      note.textContent = say("home-gui.this_text_is_as_long_as_it_can_be");
      note.hidden = false;
      take(fits);
      return;
    }
    fits = area.value;
    paintMarks();
    send();
  });
  area.addEventListener("compositionstart", () => {
    making ??= {};
    making.done ??= new Promise((resolve) => { making.end = resolve; });
  });
  const made = () => {
    if (!making) return;
    const { end } = making;
    making = null;
    end();
    if (late && !sending) bring(late);
    send();
  };
  area.addEventListener("compositionend", made);
  // Whoever leaves in the middle of a word is done with it.
  area.addEventListener("blur", made);
  // The keyboard goes back to where it was. A press, and whoever marks the text,
  // chooses another place at the same moment, and that one counts.
  area.addEventListener("focus", () => queueMicrotask(() => {
    const { selectionStart: from, selectionEnd: to } = area;
    // A new text leaves the place at its beginning or at its end.
    if (rests && from === to && [0, area.value.length].includes(to)) area.setSelectionRange(...rests);
    rests = null;
  }));
  area.addEventListener("scroll", () => {
    under.scrollTop = area.scrollTop;
    under.scrollLeft = area.scrollLeft;
  }, { passive: true });
  area.addEventListener("keydown", (event) => {
    if (command(event) && event.key.toLowerCase() === "m") {
      tabs = !tabs;
      tools.tell(tabs ? say("home-gui.tab_writes_a_tab_now") : say("home-gui.tab_moves_on_now"));
      event.preventDefault();
    } else if (event.key === "Tab" && tabs && !event.shiftKey && !area.readOnly) {
      event.preventDefault();
      area.setRangeText("\t", area.selectionStart, area.selectionEnd, "end");
      area.dispatchEvent(new Event("input"));
    }
  });
  // One browser says it of the text itself, the other one of the whole page.
  for (const says of [area, document]) says.addEventListener("selectionchange", onSelection);
  function onSelection() {
    if (focusedBy(area) !== area || selecting) return;
    selecting = setTimeout(async () => {
      selecting = 0;
      // The places belong to the text that Home has.
      if (sending || pending || area.value !== held) return;
      const from = bytes(held.slice(0, area.selectionStart));
      const to = from + bytes(held.slice(area.selectionStart, area.selectionEnd));
      const name = `${revision}:${from}:${to}`;
      if (name === told) return;
      told = name;
      tools.did({ selected: [id, from, to] }).catch(() => {});
    }, 100);
  }

  return {
    root,
    focus: () => area.focus({ preventScroll: true }),
    set(element, editor) {
      id = element.id;
      label.textContent = editor.label;
      area.id = `a-${id}`;
      label.htmlFor = area.id;
      area.readOnly = editor.read_only;
      area.wrap = editor.wraps ? "soft" : "off";
      root.classList.toggle("s-fixed", editor.fixed_width);
      root.classList.toggle("s-no-wrap", !editor.wraps);
    },
    bring,
    /** Whether Home has all of the text now. */
    async settled() {
      made();
      send();
      // One more goes each time that the app wrote too.
      for (let last; last !== going;) await (last = going);
      return area.readOnly || (!pending && area.value === held);
    },
    gone() {
      made();
      // The last words still go.
      tries = 5;
      void send();
      document.removeEventListener("selectionchange", onSelection);
      clearTimeout(selecting);
    },
  };
}
