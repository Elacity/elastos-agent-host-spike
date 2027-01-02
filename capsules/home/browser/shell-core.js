import "./words.js";
import { createDeskStage } from "./home-desk-stage.js";
export const activeShellRoot = document.querySelector("#active-shell-root");
// The frame of the active shell, or the place in this page that stands for it.
const desktopPlace = document.querySelector("#home-desktop");
export const activeShellFrame = desktopPlace && createDeskStage(desktopPlace, { token: () => getHomeAuthorityToken() });
export const homeShellBootMask = document.querySelector("#home-shell-boot-mask");
export const shellHostRecovery = document.querySelector("#shell-host-recovery");
export const shellHostRecoveryTitle = document.querySelector("#shell-host-recovery-title");
export const shellHostRecoveryCopy = document.querySelector("#shell-host-recovery-copy");
export const shellHostRecoveryDetail = document.querySelector("#shell-host-recovery-detail");
export const shellHostRecoveryHomeButton = document.querySelector("#shell-host-recovery-home");
export const shellHostRecoveryReloadButton = document.querySelector("#shell-host-recovery-reload");
export const shellHostRecoverySignOutButton = document.querySelector("#shell-host-recovery-sign-out");
export const shellHostRecoveryTerminalButton = document.querySelector("#shell-host-recovery-terminal");
export const shellHostRecoverySystemButton = document.querySelector("#shell-host-recovery-system");

export const HOME_SHELL_HOST_ID = "home-shell-host";
export const HOME_GUI_SHELL_ID = "home-gui";
export const SYSTEM_APP_ID = "system";
export const PEOPLE_TARGET_ID = "people";

export function homeActiveShellName(value) {
  return typeof value === "string" ? value.trim() : "";
}

export const shellState = {
  summaryRefreshDebounceTimer: null,
  summaryRefreshInFlight: false,
  summaryVisibilityRefreshBound: false,
  homeEventsCursor: "",
  homeEventsTimer: null,
  homeEventsInFlight: false,
  homeEventsSource: null,
  homeEventsStreamFailed: false,
  sessionRefreshTimer: null,
  currentSummary: null,
  requestSummaryRefresh: null,
  activeShellRootTarget: "",
  activeShellRootRoute: "",
  activeShellRootHomeToken: "",
  activeShellRootLaunchSeq: 0,
  pendingAppliedShellTarget: "",
  homeGuiMounted: false,
};

export let homeAuthorityToken = "";
let homeAuthorityContext = null;

export function setHomeAuthorityToken(value, session = {}) {
  homeAuthorityToken = typeof value === "string" ? value.trim() : "";
  const fields = [session?.principal_id, session?.session_id, session?.proof_binding_id];
  const identity = fields.every((field) => typeof field === "string" && field.trim())
    ? JSON.stringify(fields) : null;
  if (!homeAuthorityToken) {
    homeAuthorityContext = null;
  } else if (!identity || homeAuthorityContext?.identity !== identity) {
    homeAuthorityContext = { identity };
  }
}

export function clearHomeAuthorityToken() {
  homeAuthorityToken = "";
  homeAuthorityContext = null;
}

export function getHomeAuthorityToken() { return homeAuthorityToken; }

export function createHomeAuthorityCheck() {
  const authority = homeAuthorityContext;
  return () => Boolean(authority && authority === homeAuthorityContext && homeAuthorityToken);
}

export function hasHomeAuthorityToken() {
  return Boolean(homeAuthorityToken);
}

export function createHomeBackgroundImageReader() {
  // The authenticated session response identifies the launch's authority.
  // Token renewal keeps it; sign-out or another session retires the reader.
  const authority = homeAuthorityContext;
  return async () => {
    if (!homeAuthorityToken) throw new Error(say.english("home.home_sign_in_is_required"));
    if (!authority || authority !== homeAuthorityContext) throw new Error(say.english("home.home_session_changed"));
    const response = await fetch("/api/apps/home/appearance/background-image", {
      headers: { "x-elastos-home-token": homeAuthorityToken },
      cache: "no-store",
      signal: AbortSignal.timeout(15_000),
    });
    if (!response.ok) throw new Error(say.english("home.home_could_not_read_the_background_image"));
    const blob = await response.blob();
    if (authority !== homeAuthorityContext) throw new Error(say.english("home.home_session_changed"));
    return blob;
  };
}

// Home calls the Desktop by its former name for a page that does not say this:
// it is one of an earlier version, which stays open after an update.
const DRAWS_ITS_DESKTOP = { "x-elastos-home-desktop": "home-desk" };

export async function fetchJson(url, init) {
  const requiresHomeAuthority = url.startsWith("/api/apps/home/wallet-connector/")
    || url.startsWith("/api/apps/home/wallet-question")
    || url.startsWith("/api/home/publisher-trust/")
    || url.startsWith("/api/auth/passkey-step-up/")
    || url === "/api/apps/home/launch"
    || url === "/api/apps/home/active-shell"
    || url === "/api/apps/home/shared-content/get"
    || url === "/api/apps/home/shared-content/check"
    || url.startsWith("/api/apps/home/share-file/")
    || url === "/api/home/cli-mint/waiting"
    || url === "/api/home/cli-mint/begin"
    || url === "/api/home/cli-mint/approve"
    || url === "/api/home/cli-mint/cancel"
    || String(url).split("?")[0] === "/api/apps/home/frame";
  const authorityHeaders = requiresHomeAuthority && homeAuthorityToken
    ? { "x-elastos-home-token": homeAuthorityToken }
    : {};
  // home-boot-hint.js asked the first two questions before this file had come.
  const early = globalThis.homeFirstAnswers?.get(url);
  if (early) globalThis.homeFirstAnswers.delete(url);
  const response = await (early || fetch(url, {
    ...init,
    headers: {
      "content-type": "application/json",
      ...(url === "/api/apps/home/summary" ? DRAWS_ITS_DESKTOP : {}),
      ...authorityHeaders,
      ...(init && init.headers ? init.headers : {}),
    },
  }));
  if (early) init?.signal?.throwIfAborted();
  if (!response.ok) {
    if ([401,403].includes(response.status) && url !== "/api/auth/sessions/refresh") {
      window.dispatchEvent(new Event("home:session-check"));
    }
    const detail = await response.text().catch(() => "");
    const error = new Error(
      say.english("home.request_failed_status_status_text_value", { status: response.status, statusText: response.statusText, value: detail ? ` ${detail}` : "" }),
    );
    error.status = response.status;
    error.detail = detail.trim();
    error.retryAfter = Number(response.headers?.get("retry-after"));
    error.sinceLock = Number(response.headers?.get("x-elastos-since-lock")) || undefined;
    throw error;
  }
  return response.json();
}

export function allVisibleTargets(summary) {
  if (!summary || !Array.isArray(summary.targets)) {
    return [];
  }
  return summary.targets.filter((target) => target?.role !== "shell");
}

export function targetById(summary, targetId) {
  return allVisibleTargets(summary).find((target) => target.target === targetId) || null;
}
