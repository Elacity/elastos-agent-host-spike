// System has two faces: the app, drawn on the larger screen, and Home's own page
// for passkeys, the Recovery Kit, updates, models, agents and what apps may do.
// Home selects one at launch (gateway_home_page.rs). A request for the app
// from Home's page keeps the page open with the person's edits.
import "./words.js";
export const SYSTEM_PAGE_ROUTE = "/apps/system/";
const CAREFUL_SETTINGS = new Set(["account", "security", "models", "agents", "permissions"]);

// The apps that open in a browser tab of their own and never in a window. Home's
// page opens them (home-tabs.js); gateway_home_tab.rs has the list that counts.
export const OPENS_IN_TAB = new Set(["creator", "custody", "elacity-player", "elacity-reader", "file-viewer"]);

function pathOf(route) {
  try {
    return new URL(route, "http://home.invalid").pathname;
  } catch {
    return "";
  }
}

/** Whether this window of System shows Home's own page. */
export function isHomesOwnPage(route) {
  return pathOf(route) === SYSTEM_PAGE_ROUTE;
}

/** What Home answered to a start, or an empty object. Home's page hands an error on as one text, and the answer stands
    at its end. */
export function refusalIn(error) {
  const text = typeof error?.message === "string" ? error.message : "";
  try {
    return JSON.parse(text.slice(text.indexOf("{"))) || {};
  } catch {
    return {};
  }
}

/** Whether a start was refused because nobody is signed in any more. A refusal of the app itself has a code, and signing
    in again would not open it. */
export function signInRefused(error) {
  const status = Number(error?.status);
  return status === 401 || status === 403 && !refusalIn(error).code;
}

/** Whether Home answers this query with its own page. `listed` is the address
    of System in Home's list of apps: what opens when nothing is named. */
export function wantsHomesOwnPage(query = {}, listed = "") {
  if (query.view === "page") return true;
  if (query.view === "app") return false;
  return CAREFUL_SETTINGS.has(query.settings) || query.focus === "update"
    || Object.hasOwn(query, "recovery") || isHomesOwnPage(listed);
}

// Sections that only the app has, and where the page shows the same.
const PLACES_ON_THE_PAGE = Object.freeze({
  backup: { settings: "security" },
  updates: { settings: "about", focus: "update" },
  details: { settings: "security" },
});

/** What the page is told to show. It does not know about the faces. */
export function pageQuery({ view, run, ...query } = {}) {
  return PLACES_ON_THE_PAGE[query.settings] ?? query;
}

export const PASSKEYS_AND_RECOVERY = Object.freeze({ view: "page", settings: "account" });

// Home's own apps have a name in the language of the person. An app of
// somebody else keeps the name that its maker gave it.
const OWN_TITLES = Object.freeze({
  "home": "home-gui.app_home",
  "documents": "home-gui.app_documents",
  "chat-room": "home-gui.app_chat_room",
  "library": "home-gui.app_library",
  "marketplace": "home-gui.app_marketplace",
  "people": "home-gui.app_people",
  "inbox": "home-gui.app_inbox",
  "services": "home-gui.app_services",
  "system": "home-gui.app_system",
  "browser": "home-gui.app_browser",
  "wallet": "home-gui.app_wallet",
  "assistant": "home-gui.app_assistant",
  "creator": "home-gui.app_creator",
  "custody": "home-gui.app_custody",
  "archive-manager": "home-gui.app_archive_manager",
  "media-viewer": "home-gui.app_media_viewer",
  "gba-emulator": "home-gui.app_gba_emulator",
  "gba-nonogram": "home-gui.app_gba_nonogram",
});

export function canonicalTargetTitle(targetId, title) {
  const given = (typeof title === "string" && title.trim()) || targetId;
  const own = Object.hasOwn(OWN_TITLES, targetId) ? OWN_TITLES[targetId] : "";
  return own && say.english(own) === given ? say(own) : given;
}
