// What Home's page for the larger screen of an app may ask of the desktop
// (docs/UI_V03.md). The page is Home's own and holds the launch of that one
// app; what it passes on came from the app, so each part is checked here.
export const SCREEN_MESSAGE = "home:screen";
/** Where a window that shows the larger screen of an app stands. It names the app
    and its launch inside this page, and no door of Home answers it. */
export const SCREEN_ROUTE = "/home/screen";
const SETTINGS_ROUTE = "/apps/system/";
const MOST_WINDOWS = 8;
const APP = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const START_BYTES = 4096;
const FILE_URI_BYTES = 4096;
const isAgent = (id) => typeof id === "string" && /^agent:[A-Za-z0-9:._-]{1,194}$/.test(id);
// What Home's own service `library` says to the app it names for a file. The
// address of the file is in it twice.
const FILE_START_BYTES = 16 * 1024;
// Both names that a shared file can have, as Chat and Home take them.
const SHARED_FILE = /^(?:b[a-z2-7]+|Qm[1-9A-HJ-NP-Za-km-z]{44})$/;

export function isScreenRoute(route, home = globalThis.location?.href) {
  try {
    return new URL(route, home).pathname === SCREEN_ROUTE;
  } catch {
    return false;
  }
}

/** What Home answers to a launch, or says of an app in its list, as the desktop
    takes it: something that has a window and an address. Home's answer has no
    address for what this page draws, but the app, its run and its right. */
export function asWindow(answer, origin, asked = {}) {
  const { attach_kind: kind, app, run, window: number, app_token: token, query, ...rest } = answer || {};
  if (kind !== "screen" && kind !== "settings") return answer;
  const names = new URLSearchParams(kind === "settings" ? query : { ...asked, app: app || answer.viewer || answer.target });
  names.delete("run");
  if (run) names.set("run", run);
  if (number) names.set("window", String(number));
  if (token) {
    if (kind === "screen") names.set("title", answer.title || "");
    names.set("home_origin", origin);
  }
  return { ...rest, attach_kind: "iframe",
    route: `${kind === "settings" ? SETTINGS_ROUTE : SCREEN_ROUTE}${names.size ? `?${names}` : ""}${token ? `#${new URLSearchParams({ home_token: token })}` : ""}` };
}

const isPlain = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);
const hasKeys = (value, keys) =>
  isPlain(value) && Object.keys(value).sort().join() === [...keys].sort().join();
const isText = (value, most) => typeof value === "string" && value.length > 0 && value.length <= most
  // eslint-disable-next-line no-control-regex
  && !/[\u0000-\u001f\u007f]/.test(value);
const bytesOf = (value) => new TextEncoder().encode(JSON.stringify(value)).length;
const isFileStart = (value) => isPlain(value) && bytesOf(value) <= FILE_START_BYTES
  && Object.values(value).every((each) => typeof each === "string");
const isExtraWindow = (value) => Number.isInteger(value) && value > 0 && value <= 0xffff_ffff;

/** What a page of Home takes from an app that opens it. These are the names
    that Inbox has always used; a start value has no other meaning to a page. */
const PAGE_QUERIES = {
  wallet: ["wallet_request"],
  system: ["settings", "focus"],
  "chat-room": ["conversation_id"],
  assistant: ["model_cid", "offer_id"],
  marketplace: ["category"],
  "elacity-player": ["mint_id"],
  "elacity-reader": ["mint_id"],
};
/** These have one form only, whoever says them. */
const FORMS = {
  category: /^[a-z][a-z-]{0,31}$/,
  mint_id: /^[0-9a-f]{64}$/,
  model_cid: /^bafybei[a-z2-7]{51}[aeimquy4]$/,
  offer_id: /^(?:model:[0-9a-f]{64}|model:hosted-[0-9a-f]{32}|remote:[A-Za-z0-9_-]{1,128}:[A-Za-z0-9_.:-]{1,160})$/,
};
const fits = (name, value) => isText(value, 512) && (!Object.hasOwn(FORMS, name) || FORMS[name].test(value));
export function pageQuery(app, { start } = {}) {
  let given = {};
  try {
    given = start ? JSON.parse(start) : {};
  } catch {
    return {};
  }
  const names = Object.hasOwn(PAGE_QUERIES, app) ? PAGE_QUERIES[app] : [];
  return Object.fromEntries(names.filter((name) => fits(name, given?.[name])).map((name) => [name, given[name]]));
}

const ASKS = {
  // Another app, with a start value that the first one chose.
  open_app: (ask) => {
    // With the app that Home names for the file that Chat opens in Library.
    if (hasKeys(ask, ["app", "start", "file"])) {
      const { app, start } = ask;
      const opens = ASKS.open_app({ app, start });
      const file = ASKS.file(ask.file);
      const same = opens && file && app === "library" && pageStart("chat-room", app, start).objectUri === file.library;
      if (!same) return null;
      const shows = file.viewer === null ? /^(video|audio)\//.test(file.media_type)
        : file.viewer !== "library" && file.start?.objectUri === file.library;
      return shows ? { ...opens, file } : null;
    }
    if (!hasKeys(ask, ["app", "start"]) || !APP.test(ask.app)) return null;
    if (ask.start === null) return { app: ask.app, query: {} };
    if (!isPlain(ask.start)) return null;
    const start = JSON.stringify(ask.start);
    if (new TextEncoder().encode(start).length > START_BYTES) return null;
    return { app: ask.app, query: Object.keys(ask.start).length === 0 ? {} : { start } };
  },
  // One more window of the same app, or its new name. 0 is the first one.
  window: (ask) => hasKeys(ask, ["window", "title"]) && isText(ask.title, 512)
    && (ask.window === 0 || isExtraWindow(ask.window)) ? { ...ask } : null,
  close: (ask) => hasKeys(ask, ["window"]) && isExtraWindow(ask.window) ? { ...ask } : null,
  // The page of an extra window is there.
  ready: (ask) => hasKeys(ask, ["window"]) && isExtraWindow(ask.window) ? { ...ask } : null,
  badge: (ask) => hasKeys(ask, ["count"]) && Number.isInteger(ask.count)
    && ask.count >= 0 && ask.count <= 9999 ? { ...ask } : null,
  front: (ask) => hasKeys(ask, []) ? {} : null,
  // The launch has ended. Only the page of the first window gets a new one.
  renew: (ask) => hasKeys(ask, []) ? {} : null,
  // The app has stopped and the person opens it again.
  again: (ask) => hasKeys(ask, []) ? {} : null,
  settings: (ask) => (hasKeys(ask, ["page"])
    || (ask?.page === "agents" && isAgent(ask.agent) && (hasKeys(ask, ["page", "agent"])
      || (hasKeys(ask, ["page", "agent", "task"]) && ask.task === true))))
    && /^[a-z-]{1,32}$/.test(ask.page) ? { ...ask } : null,
  file: (ask) => hasKeys(ask, ["library", "viewer", "name", "media_type", "start"])
    && isText(ask.library, FILE_URI_BYTES) && ask.library.startsWith("localhost://")
    && new TextEncoder().encode(ask.library).length <= FILE_URI_BYTES
    && (ask.viewer === null || APP.test(ask.viewer))
    && (ask.start === null || (ask.viewer !== null && isFileStart(ask.start)))
    && [ask.name, ask.media_type].every((value) => typeof value === "string" && value.length <= 512)
    ? { ...ask } : null,
};

/** `{ kind, ask }` when this is something a screen may say, or null. */
export function readScreenMessage(data) {
  if (!hasKeys(data, ["type", "homeToken", "ask"]) || data.type !== SCREEN_MESSAGE
    || !isPlain(data.ask)) return null;
  const [kind, ...more] = Object.keys(data.ask);
  if (more.length > 0 || !Object.hasOwn(ASKS, kind)) return null;
  const ask = ASKS[kind](data.ask[kind]);
  return ask && { kind, ask };
}

/** Where a file of Library opens: in the app that shows it, with what Home says
    to that app, or in Library at its folder. */
export function fileTarget({ library, viewer, name, media_type: mime, start }) {
  if (!viewer) {
    return { target: "library", query: { uri: library.replace(/[^/]+\/?$/, "") } };
  }
  return { target: viewer, query: start ? { ...start } : { objectUri: library, uri: library, name, mime } };
}

const isShort = (value, most) => typeof value === "string" && value.length > 0 && value.length <= most
  && value === value.trim();

/** Where an app that is still a page opens for the start value of another app.
    Only Home's own Chat may name a place, and only these: somebody by their ID
    in People, a folder of Library, a file there to open, or a shared file that
    this Home has. */
export function pageStart(from, target, start) {
  if (from !== "chat-room" || !isPlain(start)) return {};
  if (target === "people" && hasKeys(start, ["did"]) && isShort(start.did, 512)
    && /^did:key:z[1-9A-HJ-NP-Za-km-z]+$/.test(start.did)) return { did: start.did };
  if (target !== "library") return {};
  if (hasKeys(start, ["uri"]) && isShort(start.uri, 2048) && start.uri.startsWith("localhost://")) {
    return { uri: start.uri };
  }
  if (hasKeys(start, ["objectUri", "action"]) && start.action === "open" && isShort(start.objectUri, 2048)
    && start.objectUri.startsWith("localhost://")) return { objectUri: start.objectUri, action: "open" };
  const { cid, size, name, ...more } = start;
  const known = Object.keys(more).length === 0 && isShort(cid, 128) && SHARED_FILE.test(cid)
    && (size === undefined || (typeof size === "string" && /^[0-9]{1,16}$/.test(size)))
    && (name === undefined || isText(name, 512));
  return known ? { cid, ...(size ? { size } : {}), ...(name ? { name } : {}) } : {};
}

/** The frames that show one run of an app: one for each of its windows. */
export function createScreenFrames(first) {
  const windows = new Map([[0, first]]);
  const awaited = new Set();
  return {
    first,
    /** Home opens this window; its page may introduce itself once. */
    await(window) {
      if (windows.has(window) || awaited.has(window)) return false;
      if (windows.size + awaited.size >= MOST_WINDOWS) return false;
      awaited.add(window);
      return true;
    },
    has: (window) => windows.has(window) || awaited.has(window),
    /** The page of a window that Home opened. A page that loads again is known. */
    join(window, source) {
      if (windows.get(window) === source) return true;
      if ([...windows.values()].includes(source) || !awaited.delete(window)) return false;
      windows.set(window, source);
      return true;
    },
    knows: (source) => [...windows.values()].includes(source),
    leave(window) {
      awaited.delete(window);
      if (window !== 0) windows.delete(window);
    },
    sources: () => [...windows.values()],
  };
}
