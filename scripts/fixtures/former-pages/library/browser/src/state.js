export const MUTATING_PROVIDER_OPS = new Set([
  "write",
  "mkdir",
  "rename",
  "move",
  "copy",
  "trash",
  "restore",
  "delete_permanently",
  "empty_trash",
  "extract_archive",
  "compress_archive",
  "publish",
  "unpublish",
  "repair",
]);

export function createLibraryState({ queryParams, storage, perfTarget }) {
  const rawMode = queryParams.get("mode") || "";
  const state = {
    homeToken: new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "",
    mode: rawMode === "attach" ? rawMode : "browse",
    returnTarget: queryParams.get("returnTarget") || "",
    initialUri: queryParams.get("uri") || "",
    initialObjectUri: queryParams.get("objectUri") || "",
    initialAction: queryParams.get("action") || "",
    initialFind: queryParams.get("find") || "",
    initialActionHandled: false,
    roots: [],
    currentUri: "",
    listedUri: "", // the folder that `objects` are from
    currentObject: null,
    objects: [],
    objectsByUri: new Map(),
    objectsVersion: 0,
    sortedCacheKey: "",
    sortedCache: [],
    visibleCacheKey: "",
    visibleCache: [],
    folderCache: new Map(),
    folderPrefetches: new Map(),
    rootPrefetchStarted: false,
    contentRenderFrame: 0,
    contentRenderJob: 0,
    objectNodeCache: new Map(),
    selectedUris: new Set(),
    selectionAnchorUri: "",
    view: storage.getItem("library.view") || "list",
    sort: storage.getItem("library.sort") || "name",
    sortOrder: storage.getItem("library.sortOrder") || "asc",
    sidebarOrder: readStoredStringArray(storage.getItem("library.sidebarOrder")),
    showHidden: storage.getItem("library.showHidden") === "true",
    query: "",
    found: { query: "", looking: false, reading: false, failed: false, objects: [] },
    foundByUri: new Map(),
    foundVersion: 0,
    loading: false,
    loadSeq: 0,
    eventSource: null,
    eventReconnectTimer: null,
    eventRefreshTimer: null,
    uploads: [],
    previewUrl: "",
    draftCounter: 0,
    backStack: [],
    forwardStack: [],
    historyEntries: [],
    historyIndex: -1,
    historyKeyCounter: 0,
    clipboard: {
      op: "",
      items: [],
    },
  };
  const perf = perfTarget || {};
  Object.assign(perf, {
    iconFetchCount: 0,
    renderPlacesCount: 0,
    contentRenderCount: 0,
    menuRenderCount: 0,
    uploadRenderCount: 0,
    uploadRenderScheduledCount: 0,
    lastContentRender: null,
    lastMenuRender: null,
    folderCacheHits: 0,
    folderCacheSize: 0,
    objectNodeCacheHits: 0,
    objectNodeCacheMisses: 0,
  });
  return { state, perf };
}

function readStoredStringArray(value) {
  try {
    const parsed = JSON.parse(value || "[]");
    return Array.isArray(parsed)
      ? parsed.filter((entry) => typeof entry === "string" && entry)
      : [];
  } catch {
    return [];
  }
}

export function setLibraryObjects(state, objects) {
  state.objects = Array.isArray(objects) ? objects : [];
  state.objectsByUri = new Map(state.objects.map((object) => [object.uri, object]));
  state.objectsVersion += 1;
  invalidateVisibleCache(state);
}

export function cacheFolderListing(state, perf, uri, objects, object = null) {
  const safeObjects = Array.isArray(objects) ? objects : [];
  let signature = "";
  const cached = {
    object,
    objects: safeObjects,
    // Only a listing that is shown a second time is compared.
    get signature() {
      signature ||= `${folderListingSignature(safeObjects)}\u0000${folderObjectSignature(object)}`;
      return signature;
    },
  };
  state.folderCache.set(uri, cached);
  perf.folderCacheSize = state.folderCache.size;
  return cached;
}

function folderObjectSignature(object) {
  if (!object) return "";
  const metadata = object.metadata || {};
  return [
    object.uri || "",
    metadata.readonly === false ? "writable" : "readonly",
    metadata.access_policy || "",
    metadata.webspace_kind || "",
  ].join("\u0001");
}

// One comparer for all names. Without it each comparison looks up the rules of
// the person's language again.
const byName = new Intl.Collator(undefined, { sensitivity: "base" });
const byType = new Intl.Collator();

export function visibleObjectsForState(state) {
  const sorted = sortedObjectsForState(state);
  const cacheKey = `${state.sortedCacheKey}\u0000${state.foundVersion}\u0000${state.query}`;
  if (state.visibleCacheKey === cacheKey) return state.visibleCache;
  const query = searchable(state.query.trim());
  state.visibleCache = query ? objectsWith(state, sorted, query) : sorted;
  state.visibleCacheKey = cacheKey;
  return state.visibleCache;
}

/** What has the words: in the open folder, and what Home found elsewhere. */
function objectsWith(state, sorted, query) {
  const answered = searchable(state.found?.query || "") === query;
  // Home knows the words of the text files in this folder too.
  const here = sorted.filter((object) => searchText(object).includes(query)
    || (answered && state.foundByUri.has(object.uri)));
  // Home found these in all places. The open folder has its own already.
  const elsewhere = (state.found?.objects || []).filter((object) => !state.objectsByUri.has(object.uri)
    && (answered || searchable(String(object.name || "")).includes(query)));
  return elsewhere.length ? [...here, ...elsewhere].sort(inOrder(state)) : here;
}

function inOrder(state) {
  return (left, right) => {
    if (left.kind !== right.kind) {
      return left.kind === "directory" ? -1 : 1;
    }
    let result = 0;
    if (state.sort === "modified") result = Number(left.modified_at || 0) - Number(right.modified_at || 0);
    else if (state.sort === "size") result = Number(left.size || 0) - Number(right.size || 0);
    else if (state.sort === "type") result = byType.compare(String(left.mime || ""), String(right.mime || ""));
    else result = byName.compare(String(left.name || ""), String(right.name || ""));
    return state.sortOrder === "desc" ? -result : result;
  };
}

/** Sorted once for a listing. A search only leaves out, and keeps the order. */
function sortedObjectsForState(state) {
  const cacheKey = [
    state.objectsVersion,
    state.showHidden ? "hidden" : "visible",
    state.sort,
    state.sortOrder,
  ].join("\u0000");
  if (state.sortedCacheKey === cacheKey) return state.sortedCache;
  const objects = state.objects.filter((object) => state.showHidden || !String(object.name || "").startsWith("."));
  objects.sort(inOrder(state));
  state.sortedCacheKey = cacheKey;
  state.sortedCache = objects;
  return objects;
}

// The letters count, not how they are written: "ä" may be one character or two.
const searchable = (text) => text.normalize("NFKC").toLowerCase();
const searchTexts = new WeakMap();

function searchText(object) {
  let text = searchTexts.get(object);
  if (text === undefined) {
    text = searchable([object.name, object.uri, object.mime, object.content_cid || "", object.published_cid || ""]
      .join("\n"));
    searchTexts.set(object, text);
  }
  return text;
}

function invalidateVisibleCache(state) {
  state.sortedCacheKey = "";
  state.sortedCache = [];
  state.visibleCacheKey = "";
  state.visibleCache = [];
}

function folderListingSignature(objects) {
  return JSON.stringify((Array.isArray(objects) ? objects : []).map((object) => [
    object.uri,
    object.revision,
    object.kind,
    object.name,
    object.size,
    object.modified_at,
    object.content_cid || "",
    object.published_cid || "",
    object.availability || "",
    object.metadata?.visibility?.placement || "",
    object.metadata?.visibility?.effective_access || "",
    object.published ? 1 : 0,
    object.shared ? 1 : 0,
    object.shared_with || [],
    object.blocked_reason || "",
  ]));
}
