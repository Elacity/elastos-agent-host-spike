// What an app starts with. The view names a start value by a number or by what
// it is for; the value itself stays here.
import { chatPlace } from "../chat-place.js";
import { PASSKEYS_AND_RECOVERY } from "../shell-system.js?v=home-20261224s";
import { desktopObjects, isBin, viewerOf } from "./facts.js";

const MOST_TICKETS = 256;
// People, settings, chats and the files of the last searches.
const MOST_NAMED = 2048;
const LIBRARY_ACTIONS = {
  download: "download",
  properties: "properties",
  empty_bin: "empty-trash",
};
const PAGES = {
  personalization: { settings: "personalization" }, security: { settings: "security" }, about: { settings: "about" },
  home: { view: "page", settings: "about" },
  update: { settings: "about", focus: "update" }, passkeys: PASSKEYS_AND_RECOVERY,
};
// Where the words of a search go on.
const WORDS = { library: "find", "chat-room": "find", assistant: "ask" };
// What a window of this app may start with again the next time: where the
// person was, not a one-time act or a choice for another app.
const RESTORED = {
  library: ["uri", "objectUri"],
  browser: ["browser_instance", "url", "browser_engine_id", "adapter_id", "remote_exit_id",
    "display_mode", "display", "guarantee_level", "guarantee"],
  "archive-manager": ["objectUri", "uri", "name", "mime", "contentCid", "archiveSupport"],
  "gba-emulator": ["capsule", "objectUri", "uri", "name"],
};

export function plainQuery(query) {
  const plain = {};
  for (const [key, value] of Object.entries(query && typeof query === "object" ? query : {})) {
    if (key.trim()) plain[key] = typeof value === "string" ? value : String(value ?? "");
  }
  return plain;
}

// A file choice that another app asked for. It has a window of its own.
export function isFileChoice(target, query) {
  return target === "library" && ((query.mode && query.mode !== "browse") || Boolean(query.returnTarget));
}

// Null: this window does not come back.
export function restorableQuery(target, query, newBrowser) {
  let plain = plainQuery(query);
  if (isFileChoice(target, plain)) return null;
  if (target === "chat-room") return chatPlace(plain);
  const keys = RESTORED[target];
  if (keys) plain = Object.fromEntries(Object.entries(plain).filter(([key]) => keys.includes(key)));
  if (target === "browser" && !plain.browser_instance) plain.browser_instance = newBrowser();
  return plain;
}

export function newBrowserInstance() {
  return `browser:${globalThis.crypto.randomUUID()}`;
}

function parentOf(uri) {
  const clean = uri.replace(/\/+$/, "");
  const at = clean.lastIndexOf("/");
  return at > "localhost://".length ? clean.slice(0, at) : clean;
}

export function createStarts({ summary, log = console }) {
  const tickets = new Map();
  const kept = new Map();
  const numbers = new Map();
  let last = 0;

  // The app that opens a file, and what it starts with.
  function forThing(id, use) {
    const object = desktopObjects(summary()).find((entry) => entry.uri === id);
    if (!object) return null;
    const folder = object.kind === "directory" && use !== "download" ? object.uri : parentOf(object.uri);
    if (use === "open" && object.kind !== "directory" && !isBin(object)) {
      const target = viewerOf(object);
      if (target === "library") return { target, query: { uri: folder, objectUri: object.uri, action: "open" } };
      return {
        target,
        query: {
          objectUri: object.uri, uri: object.uri, name: object.name || "",
          mime: object.mime || "application/octet-stream",
        },
      };
    }
    if (use === "open" || use === "reveal") return { target: "library", query: { uri: folder } };
    const action = LIBRARY_ACTIONS[use];
    return action && { target: "library", query: { uri: folder, objectUri: object.uri, action } };
  }

  return {
    // Keeps a start value, or an app that Home has started already. `further`
    // is a window more of an app: `{first, number}`.
    ticket(query, launched = null, further = null, complete = null) {
      last += 1;
      const ticket = { query: plainQuery(query), launched, further };
      if (complete) ticket.complete = complete;
      tickets.set(last, ticket);
      const others = [...tickets].filter(([, ticket]) => !ticket.named);
      for (const [old] of others.slice(0, Math.max(0, others.length - MOST_TICKETS))) tickets.delete(old);
      return last;
    },
    // The same number for the same thing, however often it is told. The ones
    // that were told last stay.
    named(key, query, target = "") {
      const name = `${key} ${JSON.stringify(query)}`;
      const number = numbers.get(name) || (last += 1);
      numbers.delete(name);
      numbers.set(name, number);
      tickets.delete(number);
      tickets.set(number, { query: plainQuery(query), launched: null, further: null, target, named: name });
      const names = numbers.keys();
      while (numbers.size > MOST_NAMED) {
        const oldest = names.next().value;
        tickets.delete(numbers.get(oldest));
        numbers.delete(oldest);
      }
      return number;
    },
    // The start values of the last time, by the names that `sessionOf` gives.
    keep(name, query) {
      kept.set(name, plainQuery(query));
    },
    // The same value once more, or null for a name that is not of the last time.
    kept: (name) => kept.get(name) || null,
    // {target, query, launched?, restored?, complete?} for an app and a start of the view.
    // Null when there is nothing any more that it could stand for.
    of(app, start) {
      if (start === "nothing" || !start) return { target: app, query: {} };
      const number = app === "system" ? start.settings?.page ?? start.ticket : start.ticket;
      if (typeof number === "number") {
        const ticket = tickets.get(number);
        if (!ticket) return null;
        const { query, launched, further, target, complete } = ticket;
        // A file belongs to the app that was named with it.
        return target && target !== app ? null : { target: app, query, launched, further, ...(complete && { complete }) };
      }
      if (typeof start.kept === "string") {
        const query = kept.get(start.kept) || {};
        return { target: app, query: app === "chat-room" ? chatPlace(query) : query, restored: true };
      }
      if (Object.hasOwn(PAGES, start.settings)) return { target: app, query: { ...PAGES[start.settings] } };
      if (typeof start.words === "string" && Object.hasOwn(WORDS, app)) return { target: app, query: { [WORDS[app]]: start.words } };
      if (start.thing) return forThing(start.thing.id, start.thing.use);
      log.warn("the desktop named a start value that nobody knows");
      return null;
    },
  };
}
