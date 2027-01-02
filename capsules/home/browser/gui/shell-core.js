import "./words.js";
import { canonicalTargetTitle } from "./shell-system.js?v=home-20261224s";
export const SYSTEM_APP_ID = "system";
export const PEOPLE_TARGET_ID = "people";

export const shellState = {
  windows: new Map(),
  // What an app counts on its icon, by app. It ends with the app's window.
  screenBadges: new Map(),
  frameAutoFitCleanup: new WeakMap(),
  zIndexCounter: 100,
  browserWindowSerial: 0,
  activeWindowId: null,
  activeStageId: "desktop",
  extraDesktops: [],
  spaceOrder: [],
  clockTimer: null,
  summaryRefreshDebounceTimer: null,
  summaryRefreshInFlight: false,
  summaryVisibilityRefreshBound: false,
  homeEventsCursor: "",
  homeEventsTimer: null,
  homeEventsInFlight: false,
  homeEventsSource: null,
  homeEventsStreamFailed: false,
  sessionRefreshTimer: null,
  browserContextId: "",
  contextMenuOpen: false,
  currentSummary: null,
  homeBrowserState: {
    principalId: "",
    layout: null,
    session: null,
    otherSessions: [],
    recentTargets: [],
  },
  shellLayoutState: {
    taskbar: [],
    desktop: {},
    desktopLabels: {},
    desktopHidden: [],
    desktopIconsVisible: true,
  },
  dragState: null,
  geometryInteractionCount: 0,
  lastInteractionEndedAt: 0,
  contextMenuTarget: { kind: "desktop" },
  contextMenuIgnoreOutsideUntil: 0,
  selectedDesktopTargetId: null,
  marqueeSelection: new Set(),
  recentTargetIds: [],
  selectedLauncherTargetId: null,
  launcherIgnoreOutsideUntil: 0,
  recentUiAction: { key: "", at: 0 },
  // The icon in the Dock that is pressed down, and whether its app was in front.
  dockAim: null,
  // Counts what a person did about which window is in front, and what they opened.
  // An answer that was asked for before the last of it brings no Chat forward.
  frontTurn: 0,
  lastPointer: { x: 0, y: 0, at: 0 },
  lastPointerMove: { x: 0, y: 0, at: 0 },
  editingDesktopTargetId: null,
  longPressState: null,
  restoringSession: false,
  requestSummaryRefresh: null,
  homeGuiMounted: false,
};

export function allVisibleTargets(summary) {
  if (!summary || !Array.isArray(summary.targets)) {
    return [];
  }
  return summary.targets
    .filter((target) => target?.role !== "shell")
    .map((target) => ({
      ...target,
      title: canonicalTargetTitle(target?.target, target?.title),
      description: say.again(target?.description, "server"),
    }));
}

export function targetById(summary, targetId) {
  return allVisibleTargets(summary).find((target) => target.target === targetId) || null;
}

export function mountGlyph(container, targetId, forcedTone) {
  if (targetId === "trash" || targetId === "trash-full") {
    container.dataset.tone = "raster";
    container.dataset.icon = "bin";
    container.innerHTML = "";
    return;
  }
  const tone = forcedTone || glyphTone(targetId);
  container.dataset.tone = tone;
  const capsuleIcon = capsuleIconMarkup(targetId);
  if (capsuleIcon) {
    // "raster" tells the stylesheet to drop the synthetic tile it draws behind
    // the built-in glyphs, so the capsule's own artwork stands alone.
    container.dataset.tone = "raster";
    container.innerHTML = capsuleIcon;
    return;
  }
  container.innerHTML = glyphSvg(targetId);
}

// Capsule asset routes the Runtime resolved from each capsule's declared icon
// directory. The shell keeps no icon table of its own: an app that ships an
// icon owns it, and one that ships none gets the built-in glyph below.
const CAPSULE_ICON_ROUTE = /^\/apps\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_./-]+\.png$/;

function capsuleIconVariants(targetId) {
  const target = targetById(shellState.currentSummary, targetId);
  const variants = Array.isArray(target?.icon) ? target.icon : [];
  return variants.filter((variant) => (
    Number.isFinite(variant?.size) &&
    typeof variant?.route === "string" &&
    CAPSULE_ICON_ROUTE.test(variant.route)
  ));
}

function capsuleIconMarkup(targetId) {
  const variants = capsuleIconVariants(targetId);
  if (variants.length === 0) {
    return "";
  }
  const bySize = new Map(variants.map((variant) => [variant.size, variant.route]));
  const preferred = bySize.get(128) || variants[variants.length - 1].route;
  const srcset = variants
    .map((variant) => `${variant.route} ${variant.size}w`)
    .join(", ");
  return `<img class="app-icon-img" src="${preferred}" srcset="${srcset}" sizes="(max-width: 640px) 48px, 64px" alt="" draggable="false" />`;
}

export function glyphTone(targetId) {
  if (targetId === "trash" || targetId === "trash-full") {
    return "system";
  }
  if (targetId === SYSTEM_APP_ID) {
    return "system";
  }
  if (targetId === "inbox") {
    return "docs";
  }
  if (targetId === "marketplace") {
    return "market";
  }
  if (targetId.includes("wallet")) {
    return "wallet";
  }
  if (targetId === "browser") {
    return "browser";
  }
  if (targetId.includes("file")) {
    return "docs";
  }
  if (targetId.includes("room")) {
    return "room";
  }
  if (targetId === PEOPLE_TARGET_ID) {
    return "room";
  }
  if (targetId.includes("md") || targetId.includes("doc") || targetId.includes("viewer")) {
    return "docs";
  }
  if (targetId.includes("gba") || targetId.includes("emu") || targetId.includes("game")) {
    return "games";
  }
  return "default";
}

function glyphSvg(targetId) {
  if (targetId === "trash" || targetId === "trash-full") {
    const full = targetId === "trash-full";
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M8 7.25h8" />
        <path d="M10 7.25V5.5h4v1.75" />
        <path d="M6.75 9.25h10.5l-.75 9.25a2 2 0 0 1-2 1.82h-5a2 2 0 0 1-2-1.82Z" />
        ${full ? '<path d="M9.25 12.25h5.5" /><path d="M9.75 15.25h4.5" />' : '<path d="M10 12.25v4.5" /><path d="M14 12.25v4.5" />'}
      </svg>
    `;
  }
  if (targetId === SYSTEM_APP_ID) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M12 3v3" />
        <path d="M12 18v3" />
        <path d="M4.93 4.93l2.12 2.12" />
        <path d="M16.95 16.95l2.12 2.12" />
        <path d="M3 12h3" />
        <path d="M18 12h3" />
        <path d="M4.93 19.07l2.12-2.12" />
        <path d="M16.95 7.05l2.12-2.12" />
        <circle cx="12" cy="12" r="4.2" />
      </svg>
    `;
  }
  if (targetId === "inbox") {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M4 6.75A2.25 2.25 0 0 1 6.25 4.5h11.5A2.25 2.25 0 0 1 20 6.75v10.5a2.25 2.25 0 0 1-2.25 2.25H6.25A2.25 2.25 0 0 1 4 17.25Z" />
        <path d="m5.25 7.25 5.48 4.12a2.1 2.1 0 0 0 2.54 0l5.48-4.12" />
        <path d="M8 15.5h8" />
      </svg>
    `;
  }
  if (targetId === "marketplace") {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M5 9.25 6.3 4.5h11.4L19 9.25" />
        <path d="M5 9.25h14" />
        <path d="M6 9.25V18a1.5 1.5 0 0 0 1.5 1.5h9A1.5 1.5 0 0 0 18 18V9.25" />
        <path d="M9 13.25h6" />
        <path d="M9 16.25h4" />
      </svg>
    `;
  }
  if (targetId.includes("room")) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <rect x="3.5" y="4.5" width="17" height="15" rx="3" />
        <path d="M8 9h8" />
        <path d="M8 13h4.5" />
        <circle cx="16.75" cy="13.25" r="1.25" fill="currentColor" stroke="none" />
      </svg>
    `;
  }
  if (targetId === PEOPLE_TARGET_ID) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <circle cx="9" cy="8" r="3" />
        <circle cx="16.5" cy="9.25" r="2.25" />
        <path d="M4.5 19.25a4.5 4.5 0 0 1 9 0" />
        <path d="M13.25 17.75a3.5 3.5 0 0 1 6.25 1.5" />
      </svg>
    `;
  }
  if (targetId.includes("file")) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M4.5 7.25A2.25 2.25 0 0 1 6.75 5h3.35a2 2 0 0 1 1.4.57l1.18 1.18a2 2 0 0 0 1.41.58h3.16A2.25 2.25 0 0 1 19.5 9.6v7.65a2.25 2.25 0 0 1-2.25 2.25H6.75a2.25 2.25 0 0 1-2.25-2.25Z" />
        <path d="M7.75 12.25h8.5" />
        <path d="M7.75 15.25h5.75" />
      </svg>
    `;
  }
  if (targetId.includes("gba") || targetId.includes("emu") || targetId.includes("game")) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <rect x="4" y="8" width="16" height="8" rx="4" />
        <path d="M8 12h4" />
        <path d="M10 10v4" />
        <circle cx="15.5" cy="11" r="0.9" fill="currentColor" stroke="none" />
        <circle cx="17.8" cy="13" r="0.9" fill="currentColor" stroke="none" />
      </svg>
    `;
  }
  if (targetId.includes("wallet")) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M4 8.2A2.2 2.2 0 0 1 6.2 6h11.6A2.2 2.2 0 0 1 20 8.2v7.6a2.2 2.2 0 0 1-2.2 2.2H6.2A2.2 2.2 0 0 1 4 15.8Z" />
        <path d="M17 10.25h3v3.5h-3a1.75 1.75 0 1 1 0-3.5Z" />
        <path d="M6.5 8.25h7" />
      </svg>
    `;
  }
  if (targetId === "browser") {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <circle cx="12" cy="12" r="7.75" />
        <path d="M4.6 10h14.8" />
        <path d="M4.6 14h14.8" />
        <path d="M12 4.25c2.15 2.1 3.2 4.68 3.2 7.75s-1.05 5.65-3.2 7.75" />
        <path d="M12 4.25C9.85 6.35 8.8 8.93 8.8 12s1.05 5.65 3.2 7.75" />
      </svg>
    `;
  }
  if (targetId.includes("md") || targetId.includes("doc") || targetId.includes("viewer")) {
    return `
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M7 3.75h7l4 4V20a1.25 1.25 0 0 1-1.25 1.25h-9.5A1.25 1.25 0 0 1 6 20V5A1.25 1.25 0 0 1 7.25 3.75Z" />
        <path d="M14 3.75V8h4" />
        <path d="M9 12h6" />
        <path d="M9 15h6" />
      </svg>
    `;
  }
  return `
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <rect x="4" y="4" width="7" height="7" rx="1.5" />
      <rect x="13" y="4" width="7" height="7" rx="1.5" />
      <rect x="4" y="13" width="7" height="7" rx="1.5" />
      <rect x="13" y="13" width="7" height="7" rx="1.5" />
    </svg>
  `;
}
