// What Home's summary says, in the words of the desktop view
// (docs/HOME_DESK.md). The page gives the view names and texts. What an app
// starts with, web addresses and every token stay here.

import "../words.js";
import { quietNow, friendChatOf } from "../shell-friend-notice.js";
import { SETTINGS, fileDetail, fileFace, settingsIn } from "../shell-search.js";
import { OPENS_IN_TAB, canonicalTargetTitle, wantsHomesOwnPage } from "../shell-system.js?v=home-20261224s";
const LINE = 300;
const TEXT = 2000;
const MOST_THINGS = 1000;
const MOST_NEWS = 200;
// All facts together. Home takes a little more in one turn.
const MOST_BYTES = 440 * 1024;
// An app that says nothing about its windows is opened again in the one it has.
const WINDOWS = { single: "one", hybrid: "reused", multiple: "each" };
const NEWS_KINDS = {
  wallet_approval_request: "wallet",
  capability_request: "right",
  inspect_action_request: "inspect",
  external_http_request: "web",
  hosted_route_decision: "hosted_model",
  contact_request: "contact",
  room_access_request: "room",
  service_access_request: "service",
  app_update_available: "update",
  community_presence_request: "community",
  direct_message: "friend",
};
const ASKS = new Set(["address", "message", "data", "payment", "allowance", "sale", "instruction", "transaction"]);
const ASKERS = new Set(["browser", "marketplace", "creator"]);
const MOST_PEOPLE = 500;
const MOST_FOUND = 20;
// Home draws the screen of such an app and it opens its further windows itself.
// Opening another document replaces the running Documents app.
const isRunOnce = (target) => target.target === "documents" || (target.role !== "viewer" && !target.viewer
  && String(target.route || "").startsWith("/home/screen?"));
const PROFILE = "elastos.profile.readiness/v1";
const RECOVERY = "elastos.recovery.readiness/v1";
const ACCENTS = ["blue", "purple", "pink", "red", "orange", "yellow", "green", "graphite", "custom"];

const encoder = new TextEncoder();

// At most so many bytes, without a control character, cut at a whole letter.
export function line(value, most = LINE) {
  const clean = (typeof value === "string" ? value : "").replace(/[\u0000-\u001f\u007f-\u009f]+/g, " ").trim();
  return shorten(clean, most);
}

function words(value, most = TEXT) {
  const clean = (typeof value === "string" ? value : "")
    .replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]+/g, " ").trim();
  return shorten(clean, most);
}

function shorten(text, most) {
  if (encoder.encode(text).length <= most) return text;
  let short = "";
  let size = 3; // The three bytes of the last mark.
  for (const letter of text) {
    size += encoder.encode(letter).length;
    if (size > most) break;
    short += letter;
  }
  return `${short}…`;
}

const list = (value) => (Array.isArray(value) ? value : []);
// A name that the view takes. Its own names for elements are a little longer.
const isName = (id) => typeof id === "string" && id !== "" && encoder.encode(id).length <= 2200
  && !/[\u0000-\u001f\u007f-\u009f]/.test(id);
const whole = (value) => (Number.isSafeInteger(value) && value > 0 ? value : 0);

export function isBin(object) {
  return object?.metadata?.system_kind === "trash" || object?.uri?.endsWith?.("/.Trash") === true;
}

export function desktopObjects(summary) {
  return list(summary?.desktop_objects?.objects).filter((object) =>
    typeof object?.uri === "string" && object.uri.trim() !== "" &&
    typeof object.name === "string" && object.name.trim() !== "");
}

export function visibleTargets(summary) {
  return list(summary?.targets).filter((target) =>
    target?.role !== "shell" && typeof target?.target === "string" && target.target !== "");
}

function uses(object) {
  const may = (name) => list(object.capabilities).includes(name);
  const folder = object.kind === "directory";
  const opens = may("open") && (!folder || may("list"));
  const can = [];
  if (opens) can.push("open");
  if (opens || may("properties")) can.push("reveal");
  if (may("download")) can.push("download");
  if (may("properties")) can.push("properties");
  if (isBin(object) && may("empty_trash")) can.push("empty_bin");
  return can;
}

function thing(object) {
  const kind = isBin(object)
    ? (object.metadata?.empty === false ? "full_bin" : "bin")
    : (object.kind === "directory" ? "folder" : "file");
  // Library shows folders. A file has an app of its own.
  const opens = kind === "file" ? viewerOf(object) : "library";
  const about = kind === "file" ? line(object.mime) : "";
  return { id: object.uri, name: line(object.name), about, kind, can: uses(object), opens: line(opens, 256) };
}

// Library previews text beyond the Documents limit and opens archives itself.
const DOCUMENTS_MAX_BYTES = 16 * 1024;

export function viewerOf(object) {
  const fits = Number(object.size || 0) <= DOCUMENTS_MAX_BYTES;
  const viewers = list(object.viewers).filter((entry) => fits || entry?.id !== "documents");
  const viewer = viewers.find((entry) => entry?.default) || viewers[0];
  if (viewer?.id === "archive-manager") return "library";
  if (typeof viewer?.id === "string" && viewer.id.trim()) return viewer.id;
  return fits ? "documents" : "library";
}

function ready(value, schema) {
  if (value?.schema !== schema) return "unknown";
  if (value.status === "ready") return "ready";
  if (value.status !== "setup_required") return "unknown";
  return { recovery_kit_missing: "missing", recovery_kit_outdated: "outdated", recovery_unfinished: "unfinished" }[value.reason]
    || "needed";
}

// What waits for an answer. A message opens its chat, and Home's own news only
// tells; neither is an approval.
function waits(entry) {
  if (["direct_message", "community_message"].includes(entry?.kind)) return false;
  const status = String(entry?.status || "").toLowerCase();
  if (status && !["pending", "open", "unread"].includes(status)) return false;
  // This request has no action for a person who is not the owner; it waits all the same.
  if (entry?.kind === "capability_request") return true;
  return Boolean(entry?.action_ref?.action_id) && entry.severity !== "info";
}

function newsTime(entry) {
  const at = whole(entry?.created_at);
  return at < 100_000_000_000 ? at * 1000 : at;
}

// Home appends messages and contact requests after the stored entries. When
// space runs out, use the same order as home_view before taking the first 200.
function deskNews(entries) {
  if (entries.length <= MOST_NEWS) return entries;
  const byNews = (a, b) => Number(a?.read === true) - Number(b?.read === true) || newsTime(b) - newsTime(a);
  return entries.slice().sort(byNews).slice(0, MOST_NEWS);
}

function news(entry, named) {
  const id = String(entry?.id || entry?.action_ref?.action_id || "");
  return {
    id: line(id, 2000),
    app: line(entry?.source_app),
    kind: NEWS_KINDS[entry?.kind] || "plain",
    title: line(entry?.title) || say("home-gui.news"),
    text: words(entry?.body),
    read: entry?.read === true,
    at_ms: newsTime(entry),
    answers: typeof entry?.action_ref?.action_id === "string",
    here: Boolean(entry?.asked_in),
    asks: ASKS.has(entry?.asks) ? entry.asks : "unknown",
    asker: ASKERS.has(entry?.source_app) ? entry.source_app : "unknown",
    start: entry?.kind === "direct_message" && friendChatOf(entry)
      ? named(`chat:${friendChatOf(entry)}`, { conversation_id: friendChatOf(entry) }) : 0,
  };
}

export function lookOf(summary) {
  const look = summary?.appearance || {};
  const custom = String(look.accent_custom || "").trim().toLowerCase();
  return {
    theme: ["dark", "light", "auto"].includes(look.theme) ? look.theme : "dark",
    accent: ACCENTS.includes(look.accent) ? look.accent : "blue",
    accent_custom: /^#[0-9a-f]{6}$/.test(custom) ? custom : "#4f7fff",
    dock_auto_hide: look.dock_auto_hide === true,
    sounds: look.sounds === true,
    focus: look.focus_mode === true,
  };
}

// -- what a search leads to --------------------------------------------------

const FILE_ICONS = { "file-text": "file_text", "file-pdf": "file_pdf", "file-image": "file_image", "file-video": "file_video",
  "file-audio": "file_audio", "file-zip": "file_zip", folder: "folder" };

// People, the pages of Settings and the folder that everybody looks for, in the
// person's language. Where each of them leads stays here, behind a number.
function places(summary, named) {
  const contacts = list(summary?.people?.contacts).filter((contact) => String(contact?.display_name || "").trim());
  const people = contacts.slice(0, MOST_PEOPLE).map((contact) => {
    const chat = contact.can_message === true && contact.conversation_id ? String(contact.conversation_id) : "";
    return {
      id: line(`person:${contact.contact_id}`, 512),
      kind: "person",
      title: line(contact.display_name),
      detail: contact.relationship === "requested" ? say("home-gui.invited_not_here_yet")
        : chat ? say("home-gui.opens_your_chat") : say("home-gui.in_people"),
      words: line(contact.handle),
      icon: { named: "person" },
      app: chat ? "chat-room" : "people",
      start: chat ? named(`chat:${chat}`, { conversation_id: chat }) : 0,
    };
  });
  const settings = settingsIn(say).map(({ name, page, where, words, focus, recovery }, at) => {
    const query = { settings: page, ...(focus ? { focus } : {}), ...(recovery ? { recovery } : {}) };
    const home = wantsHomesOwnPage(query);
    const id = `settings:${at}`;
    return {
      id, kind: home ? "home_setting" : "setting",
      title: line(name),
      detail: line(say(home ? "home-gui.this_home_where" : "home-gui.settings_where", { where })),
      words: line(`${SETTINGS[at].name} ${words} ${where}`),
      icon: { app: "system" },
      app: "system",
      start: named(id, home ? { view: "page", ...query } : query),
    };
  });
  const root = summary?.browser_state?.localhost_root;
  const uri = typeof root === "string" && root ? `${root.replace(/\/+$/, "")}/Documents` : "";
  // Who looks for "Documents" finds the folder of that name.
  const folder = uri ? [{
    id: line(`file:${uri}`, 2200), kind: "file", title: say("home-gui.documents"), detail: say("home-gui.folder"), words: "",
    icon: { named: "folder" }, app: "library", start: named(`file:${uri}`, { uri }),
  }] : [];
  return [...folder, ...people, ...settings];
}

/** Home's answer about the files, in the words of the view. `named` gives a
    number for what an app starts with. */
export function foundOf(answer, text, summary, named) {
  const here = new Set(visibleTargets(summary).map((entry) => entry.target));
  const files = list(answer?.hits).filter((hit) => isName(hit?.uri) && typeof hit.name === "string").slice(0, MOST_FOUND)
    .map((hit) => {
      const face = fileFace(hit);
      const [app, query] = startOf(hit, here);
      return {
        id: line(`file:${hit.uri}`, 2210), kind: hit.found_in === "text" ? "text" : "file", title: line(face.name) || line(hit.name) || "…",
        detail: line(fileDetail(hit, text, new Date(), elastosWords.locale())), words: line(hit.name),
        icon: { named: FILE_ICONS[face.icon] || "file" }, app, start: named(`file:${hit.uri}`, query, app),
      };
    });
  return { text, files, total: Math.max(files.length, whole(answer?.found)), reading: whole(answer?.waiting) > 0, failed: false };
}

// A file opens in the app for its kind. Library opens all others, archives,
// text beyond the Documents limit and those whose app is none of the list, as a
// press on them there does.
function startOf(hit, here) {
  if (hit.kind === "directory") return ["library", { uri: hit.uri }];
  const tooLargeForDocuments = hit.opens_in === "documents" && Number(hit.size || 0) > DOCUMENTS_MAX_BYTES;
  if (hit.opens_in && !tooLargeForDocuments && hit.opens_in !== "archive-manager" && here.has(hit.opens_in)) {
    return [hit.opens_in, { objectUri: hit.uri, uri: hit.uri, name: hit.name || "", mime: hit.mime || "application/octet-stream" }];
  }
  return ["library", { uri: hit.folder_uri || "", objectUri: hit.uri, action: "open" }];
}

// Whether this Home and those of other people can find each other
// (configured_people_discovery_summary in gateway_home_system.rs).
const LINKED = { visible: "yes", relay_unavailable: "no", runtime_unavailable: "no", connecting: "unknown" };
const linkedOf = ({ status } = {}) => (typeof status === "string" && status ? LINKED[status] || "off" : "unknown");

// A Home with long texts says less of them, and never nothing.
function fitting(facts) {
  const long = () => encoder.encode(JSON.stringify(facts)).length > MOST_BYTES;
  if (!long()) return facts;
  for (const app of facts.apps) app.about = line(app.about, 60);
  for (const entry of facts.news) entry.text = line(entry.text);
  while (long() && (facts.places.length > 0 || facts.things.length > 0 || facts.apps.length > 1)) {
    const list = facts.places.length > 0 ? facts.places : facts.things.length > 0 ? facts.things : facts.apps;
    list.length = Math.floor(list.length / 2);
  }
  return facts;
}

// Home's own apps have a name in the language of the person. An app of somebody
// else, and a window that an app named, keep the name that they were given.
export const appName = (app, given) => line(canonicalTargetTitle(app, given)) || app;

export function factsOf(summary, named = () => 0) {
  const runtime = summary?.runtime || {};
  const identity = summary?.identity || {};
  const notifications = summary?.notifications || {};
  const waiting = list(notifications.entries).filter(waits);
  const seen = new Set();
  const once = (item) => isName(item.id) && !seen.has(item.id) && seen.add(item.id);
  return fitting({
    person: line([identity.profile?.display_name, identity.profile?.handle, identity.profile_setup_display_name]
      .find((name) => typeof name === "string" && name.trim()) || ""),
    this_home: say("home-desk.this_home"),
    version: line(runtime.version),
    update: runtime.update_available === true ? "available"
      : runtime.update_available === false ? "current" : "unknown",
    update_says: line(runtime.update_status),
    apps: visibleTargets(summary).slice(0, MOST_THINGS).map((target) => ({
      id: target.target,
      title: appName(target.target, target.title),
      about: words(target.description),
      windows: isRunOnce(target) ? "one" : WINDOWS[target.window_policy] || (target.target_kind === "object" ? "many" : "reused"),
      item: target.target_kind === "object",
    })).filter(once),
    tabs: [...OPENS_IN_TAB],
    things: desktopObjects(summary).slice(0, MOST_THINGS).map(thing).filter(once),
    news: deskNews(list(notifications.entries)).map((entry) => news(entry, named)).filter(once),
    unread: whole(notifications.unread_count),
    attention: whole(notifications.attention_count),
    look: lookOf(summary),
    profile: ready(identity.profile_readiness, PROFILE),
    recovery: ready(identity.recovery_readiness, RECOVERY),
    // Home answered before it had read the Desktop folder.
    reading: summary?.desktop_objects?.stale === true && !summary.desktop_objects.error && desktopObjects(summary).length === 0,
    others: summary?.other_homes !== false,
    linked: linkedOf(summary?.people?.discovery),
    starts: typeof summary?.runtime?.start_with_computer === "boolean" ? summary.runtime.start_with_computer : null,
    models: summary?.capsule_catalog?.model_catalog_state !== "unconfigured",
    quiet: quietNow(notifications.quiet_hours),
    approvals: waiting.length,
    wallet_waits: waiting.filter((entry) => entry.kind === "wallet_approval_request").length,
    finds: summary?.authority?.signed_in === true && visibleTargets(summary).some((entry) => entry.target === "library"),
    places: places(summary, named).filter(once),
  });
}

// -- what is kept ------------------------------------------------------------

const px = (value) => {
  const number = Math.round(Number(value));
  return Number.isFinite(number) ? Math.max(-32_768, Math.min(32_768, number)) : 0;
};
const size = (value) => Math.max(0, px(value));
const ids = (value) => list(value).filter(isName).slice(0, MOST_THINGS);
const name = (value) => (typeof value === "string" ? line(value, 256) : "");

// The part of the kept layout that the view knows. The page keeps the rest
// beside it, so that nothing of another version is lost.
export function layoutOf(kept) {
  if (!kept || typeof kept !== "object" || Array.isArray(kept)) return null;
  const spots = Object.entries(kept.desktop && typeof kept.desktop === "object" ? kept.desktop : {})
    .filter(([id, spot]) => isName(id) && spot && typeof spot === "object")
    .slice(0, MOST_THINGS)
    .map(([id, spot]) => [id, { x: px(spot.x), y: px(spot.y) }]);
  const labels = Object.entries(
    kept.desktopLabels && typeof kept.desktopLabels === "object" ? kept.desktopLabels : {},
  ).map(([id, label]) => [id, line(label)]).filter(([id, label]) => isName(id) && label).slice(0, MOST_THINGS);
  return {
    taskbar: ids(kept.taskbar),
    desktop: Object.fromEntries(spots),
    desktopLabels: Object.fromEntries(labels),
    desktopHidden: ids(kept.desktopHidden),
    desktopIconsVisible: kept.desktopIconsVisible !== false,
    setupReminderDismissed: kept.setupReminderDismissed === true,
    firstWishDue: kept.firstWishDue === true,
    ...(Array.isArray(kept.homeDock) ? { homeDock: ids(kept.homeDock) } : {}),
    ...(Array.isArray(kept.homePages)
      ? { homePages: kept.homePages.filter(Array.isArray).slice(0, 100).map(ids) } : {}),
  };
}

// One start value for every kept window, by its place in the file.
export const keptName = (index) => `kept-${index}`;

export function sessionOf(kept) {
  if (!kept || typeof kept !== "object" || !Array.isArray(kept.windows)) return null;
  const windows = kept.windows.slice(0, 24).map((window, index) => ({
    id: keptName(index),
    systemPage: window?.target === "system" && wantsHomesOwnPage(window.query || {}),
    target: typeof window?.target === "string" ? window.target : "",
    hidden: window?.hidden === true,
    active: window?.active === true,
    maximized: window?.maximized === true,
    snap: name(window?.snap),
    fullscreenStage: window?.fullscreenStage === true,
    desktopSpaceId: name(window?.desktopSpaceId),
    x: px(window?.x ?? 48),
    y: px(window?.y ?? 60),
    width: size(window?.width ?? 560),
    height: size(window?.height ?? 404),
    restoreX: px(window?.restoreX ?? window?.x ?? 48),
    restoreY: px(window?.restoreY ?? window?.y ?? 60),
    restoreWidth: size(window?.restoreWidth ?? window?.width ?? 560),
    restoreHeight: size(window?.restoreHeight ?? window?.height ?? 404),
  })).filter((window) => window.target !== "" && window.target.length <= 256);
  return {
    windows,
    desktops: ids(kept.desktops).filter((id) => /^desk-[a-z0-9]{1,32}$/.test(id)).slice(0, 32),
    active_stage: name(kept.active_stage),
    space_order: ids(kept.space_order).map(name).slice(0, 100),
  };
}
