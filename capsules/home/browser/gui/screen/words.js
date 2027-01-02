// Text of an app as the page writes it: spans, times, sizes.
// Copies of files from other folders ask for `./words.js` and mean the sentences.
import "../words.js";

export const make = (tag, className = "", attributes = {}) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  for (const [name, value] of Object.entries(attributes)) {
    if (value !== undefined && value !== null) node.setAttribute(name, value);
  }
  return node;
};

export { focusedBy } from "../../drawing-layers.js";

export const kindOf = (element) =>
  typeof element.body === "string" ? element.body : Object.keys(element.body)[0];

export const bodyOf = (element) =>
  typeof element.body === "string" ? {} : Object.values(element.body)[0];

const DAY = 86_400_000;

/** A point in time as this person writes it, in their own zone. */
export function moment({ at_ms: at, look }, now = Date.now(), locale = globalThis.elastosWords?.locale()) {
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return "";
  const thisYear = date.getFullYear() === new Date(now).getFullYear();
  const day = { day: "numeric", month: "long", ...(thisYear ? {} : { year: "numeric" }) };
  const clock = { hour: "2-digit", minute: "2-digit" };
  const written = (parts) => new Intl.DateTimeFormat(locale, parts).format(date);
  if (look === "day") return written(day);
  if (look === "clock") return written(clock);
  if (look === "day_and_clock") return written({ ...day, ...clock });
  const passed = at - now;
  const size = Math.abs(passed);
  if (size >= 30 * DAY) return written(day);
  const relative = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  if (size < 60_000) return relative.format(0, "minute").replace(/^this minute$/, "now");
  if (size < 3_600_000) return relative.format(Math.round(passed / 60_000), "minute");
  if (size < DAY) return relative.format(Math.round(passed / 3_600_000), "hour");
  return relative.format(Math.round(passed / DAY), "day");
}

const STYLES = [[1, "strong"], [2, "em"], [4, "code"], [8, "s"]];

/** Only an address in the web is a link. Home's checks say so too; this page
    does not rely on it, for a link here would stand in Home's own page. */
export const isWebAddress = (link) => /^https?:\/\/[^/?#@\s]+([/?#]\S*)?$/.test(link);

const LETTER = /\p{L}/u;
const FROM_RIGHT = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufefc]/;

/** Whether a text begins at the right, by its first letter. */
export function beginsRight(text) {
  const [first] = text.match(LETTER) || [];
  return first !== undefined && FROM_RIGHT.test(first);
}

// The words of a row stay on the side of the list, whichever way they read.
const LISTED = /^s-(?:title|second|note|cell-words|who|at)$/;

/** Writes spans into `node`. `openLink` shows a web address before it opens.
    Each span keeps its own direction, so none turns round the words beside it. */
export function writeSpans(node, spans, openLink) {
  const text = plainText(spans);
  const page = globalThis.elastosWords?.direction() === "rtl" ? "rtl" : "ltr";
  const own = beginsRight(text) ? "rtl" : LETTER.test(text) ? "ltr" : page;
  const kind = node.className || "";
  const listed = LISTED.test(kind);
  if (kind.split(" ").includes("s-code")) node.dir = "ltr";
  else if (own !== page && !listed) node.dir = own;
  else node.removeAttribute("dir");
  const apart = (parts) => {
    if (spans.length < 2) return parts;
    const own = make("bdi");
    own.append(...parts);
    return [own];
  };
  const written = spans.flatMap((span) => {
    let made = document.createTextNode(span.text);
    for (const [bit, tag] of STYLES) {
      if (span.style & bit) {
        const wrap = make(tag);
        wrap.append(made);
        made = wrap;
      }
    }
    if (span.style & 16) {
      const wrap = make("span", "s-quiet");
      wrap.append(made);
      made = wrap;
    }
    if (span.link && isWebAddress(span.link)) {
      const link = make("a", "s-link", { href: span.link, rel: "noreferrer" });
      link.append(made);
      link.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        openLink(span.link);
      });
      made = link;
    }
    if (!span.when) return apart([made]);
    const time = make("time", "", { datetime: new Date(span.when.at_ms).toISOString() });
    time.textContent = moment(span.when);
    if (span.when.look === "ago") time.dataset.ago = String(span.when.at_ms);
    return apart(span.text ? [made, time] : [time]);
  });
  if (listed && own !== page) {
    const whole = make("bdi", "", { dir: own });
    whole.append(...written);
    node.replaceChildren(whole);
  } else node.replaceChildren(...written);
}

/** "3 minutes ago" goes on while the page is open. */
export function refreshTimes(root, now = Date.now()) {
  for (const time of root.querySelectorAll("time[data-ago]")) {
    const text = moment({ at_ms: Number(time.dataset.ago), look: "ago" }, now);
    if (time.textContent !== text) time.textContent = text;
  }
}

export const plainText = (spans) => spans
  .map((span) => span.text + (span.when ? moment(span.when) : "")).join("");

const encoder = new TextEncoder();

export const bytesIn = (text) => encoder.encode(text).length;

/** The longest beginning of `text` that fits, without half a character. */
export function cutToBytes(text, most) {
  if (text.length * 3 <= most || bytesIn(text) <= most) return text;
  const { read } = encoder.encodeInto(text, new Uint8Array(most));
  return text.slice(0, read);
}

export function fileSize(bytes) {
  const units = ["byte", "kilobyte", "megabyte", "gigabyte"];
  let size = bytes;
  let unit = 0;
  while (size >= 1000 && unit < units.length - 1) {
    size /= 1000;
    unit += 1;
  }
  return new Intl.NumberFormat(globalThis.elastosWords?.locale(), {
    style: "unit", unit: units[unit], unitDisplay: "short",
    maximumFractionDigits: size < 10 && unit > 0 ? 1 : 0,
  }).format(size);
}

export const widthClass = (width) => width < 640 ? "compact" : width < 1008 ? "medium" : "wide";

/** An arrow key as it reads along the line: from right to left, the left arrow goes on. */
export function alongKey(key) {
  if (globalThis.elastosWords?.direction() !== "rtl") return key;
  return key === "ArrowLeft" ? "ArrowRight" : key === "ArrowRight" ? "ArrowLeft" : key;
}

/** Where a menu begins beside `at`: at the start of its line, and on the side it goes to. */
export function menuLeft(at, { x, wide, width }, below) {
  if (globalThis.elastosWords?.direction() === "rtl") {
    const left = (below ? at.left + 4 : at.right) - x - width;
    return left < 8 ? (below ? at.right - 4 : at.left) - x : left;
  }
  const left = (below ? at.right - 4 : at.left) - x;
  return left + width > wide - 8 ? (below ? at.left + 4 : at.right) - x - width : left;
}

/** What a person who hears the page learns of a row that folds. */
export const foldWord = (unfolded) => (unfolded ? say("home-gui.unfolded") : say("home-gui.folded"));

/** The tone of a badge, for a person who hears the page. */
export function toneWord(tone) {
  const key = { good: "home-gui.tone_good", warning: "home-gui.tone_warning", bad: "home-gui.tone_problem" }[tone];
  return ` ${say(key)}`;
}

/** A number as this person writes it. */
export const numberWord = (value) => new Intl.NumberFormat(globalThis.elastosWords?.locale(), {
  useGrouping: false, maximumFractionDigits: 10,
}).format(Number(value));

/** The language that dictation listens for: Home's, when it is another than the browser's. */
export function voiceLanguage(browser) {
  const own = globalThis.elastosWords?.locale();
  return own && own !== "ar-XB" ? own : browser;
}

export const isApple = /Mac|iPhone|iPad/.test(globalThis.navigator?.platform || "");
export const command = (event) => (isApple ? event.metaKey : event.ctrlKey) && !event.altKey;

/** What a person chose stands there at once, for Home and the app keep it so
    from here on and do not tell the page again. What did not reach Home, or
    what it refused, is not so: then the control shows again what Home has. */
export function keeps(did, show) {
  let held;
  let last = 0;
  return {
    has(value) {
      held = value;
      show(value);
    },
    did(what, value) {
      const own = last += 1;
      did(what).then(() => { held = value; }, () => { if (own === last) show(held); });
    },
  };
}
