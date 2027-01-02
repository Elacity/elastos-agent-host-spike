import "../words.js";
import {
  canPublishObject,
  canShareWithPerson,
  escapeHtml,
  hasCapability,
  homeErrorText,
  inTrash,
  isBlockedObject,
  isDirectory,
  isLink,
  isProtectedContent,
  isSharingBroken,
  isRuntimeCustodyProtectable,
  isTrashRootUri,
  isTrashUri,
  isWebSpaceUri,
  markPublishedDocuments,
  matchRoot,
  movedText,
  parentUri,
  pathCrumbs,
  publishedLink,
  viewerOptions,
} from "./model.js?v=home-sixth-1";
import { createLibraryRuntime } from "./api.js?v=home-sixth-1";
import { createHomeNavigationClient } from "/apps/home/home-navigation-client.js";
import { createLibraryActions } from "./actions.js?v=home-sixth-1";
import { createLibraryDialog } from "./dialog.js?v=home-sixth-1";
import { createLibraryEditor } from "./editor.js";
import { createLibraryFind } from "./find.js";
import { bindLibraryEvents } from "./events.js";
import { itemsAfter } from "./folder-changes.js";
import { createLibraryMenu } from "./menu.js";
import { createLibraryNavigation } from "./navigation.js";
import { createLibraryPreview } from "./preview.js";
import { isPhotoName, isPhotosUri, PHOTOS_URI } from "./photo-model.js";
import { createLibraryPhotos } from "./photos.js";
import { createLibraryRealtime } from "./realtime.js";
import { createLibraryRenderer, iconPlaceholder } from "./render.js?v=download-progress-20261112";
import { createLibrarySelection } from "./selection.js";
import {
  MUTATING_PROVIDER_OPS,
  cacheFolderListing,
  createLibraryState,
  setLibraryObjects,
  visibleObjectsForState,
} from "./state.js";
import { createLibraryUploads } from "./uploads.js?v=download-progress-20261112";
import {
  createHomeClipboardClient,
} from "/apps/home/home-clipboard-client.js?v=home-20261227a";

    const LIBRARY_SIDEBAR_WIDTH_DEFAULT = 220;
    const LIBRARY_SIDEBAR_WIDTH_MIN = 180;
    const LIBRARY_SIDEBAR_WIDTH_MAX = 320;

    const viewPreferences = new Map();
    const viewPreferenceStore = {
      getItem: (key) => viewPreferences.get(key) ?? null,
      setItem: (key, value) => viewPreferences.set(key, String(value)),
    };
    const queryParams = new URLSearchParams(window.location.search);
    const { state, perf } = createLibraryState({
      queryParams,
      storage: viewPreferenceStore,
      perfTarget: (window.__libraryPerf = window.__libraryPerf || {}),
    });
    state.searchOpen = false;
    state.sidebarWidth = LIBRARY_SIDEBAR_WIDTH_DEFAULT;
    const homeOrigin = queryParams.get("home_origin") || "";
    const homeNavigation = createHomeNavigationClient({ homeToken: state.homeToken, homeOrigin, target: "library",
      onHomeToken(token) {
        homeClipboard.setHomeToken(token);
        state.homeToken = token;
      },
      enabled: state.mode === "browse" && !queryParams.get("returnTarget") });
    const clipboardOptions = () => ({
      targetId: "library",
      homeOrigin,
      homeToken: state.homeToken,
    });
    const homeClipboard = createHomeClipboardClient(clipboardOptions());
    homeClipboard.start();
    const {
      documentsApi,
      providerApi: runtimeProviderApi,
      uploadObject,
      downloadObjectRaw,
      openTarget,
      openOutside,
      shareFile,
      deliverToTarget,
      closeSelf,
    } = createLibraryRuntime({ getHomeToken: () => state.homeToken });

    const elements = {
      lockedShell: document.getElementById("locked-shell"),
      libraryShell: document.getElementById("library-shell"),
      places: document.getElementById("places"),
      backButton: document.getElementById("back-button"),
      forwardButton: document.getElementById("forward-button"),
      upButton: document.getElementById("up-button"),
      uploadButton: document.getElementById("upload-button"),
      newFolderButton: document.getElementById("new-folder-button"),
      pickerActionButton: document.getElementById("picker-action-button"),
      toolbarSearch: document.getElementById("toolbar-search"),
      searchToggleButton: document.getElementById("search-toggle-button"),
      search: document.getElementById("search"),
      statusText: document.getElementById("status-text"),
      refreshButton: document.getElementById("refresh-button"),
      moreButton: document.getElementById("more-button"),
      gridButton: document.getElementById("grid-button"),
      listButton: document.getElementById("list-button"),
      sortSelect: document.getElementById("sort-select"),
      breadcrumbs: document.getElementById("breadcrumbs"),
      content: document.getElementById("content"),
      footerLeft: document.getElementById("footer-left"),
      footerRight: document.getElementById("footer-right"),
      fileInput: document.getElementById("file-input"),
      photoInput: document.getElementById("photo-input"),
      photos: document.getElementById("photos"),
      photosAddButton: document.getElementById("photos-add-button"),
      uploadProgress: document.getElementById("upload-progress"),
      contextMenu: document.getElementById("context-menu"),
      dialog: document.getElementById("dialog"),
      sidebar: document.querySelector(".sidebar"),
      sidebarResizer: document.getElementById("sidebar-resizer"),
    };
    let homeChromeReady = false;
    let lastHomeMenuManifestSignature = "";
    // Set by every change in this window; the next folder load re-reads the
    // roots' item state (Public's and Trash's emptiness).
    let rootStateStale = false;
    let renderContent = () => {};
    let renderFooter = () => {};
    let revealObject = () => {};
    let scheduleContentRender = () => {};
    let syncContentViewMode = () => {};
    let syncViewButtons = () => {};
    let closePreview = () => {};
    let leaveFolder = () => {};
    let previewObject = async () => {};
    let revokePreviewUrl = () => {};
    let whileAwaited = async () => null;
    let startCreateObject = () => {};
    let startRename = () => {};
    let scheduleLibraryEventRefresh = () => {};
    let startLibraryEventStream = () => {};
    let stopLibraryEventStream = () => {};
    let canPasteInto = () => false;
    let checkMyAccess = async () => {};
    let compressObjectToZip = async () => {};
    let compressSelectedObjectsToZip = async () => {};
    let copySelectedObjectsTo = async () => {};
    let copyPublishedLink = async () => {};
    let copyText = async () => {};
    let createFolder = async () => {};
    let createTextDocument = async () => {};
    let deleteObject = async () => {};
    let deleteSelectedObjects = async () => {};
    let documentsOf = async () => [];
    let downloadObject = async () => {};
    let downloadObjectAsZip = async () => {};
    let downloadSelectedObjects = async () => {};
    let downloadSelectedObjectsAsZip = async () => {};
    let downloadSharedFile = async () => {};
    let emptyTrash = async () => {};
    let extractArchiveObject = async () => {};
    let moveSelectedObjectsTo = async () => {};
    let openObject = async () => {};
    let openWithViewer = () => false;
    let openInAnotherProgram = async () => {};
    let pasteClipboardTo = async () => {};
    let protectAndListObject = async () => {};
    let publishObject = async () => {};
    let publishSelectedObjects = async () => {};
    let repairObject = async () => {};
    let restoreObject = async () => {};
    let restoreSelectedObjects = async () => {};
    let setClipboard = () => {};
    let shareAgain = async () => {};
    let showArchiveSupport = async () => {};
    let showStatusObject = async () => {};
    let trashObject = async () => {};
    let trashSelectedObjects = async () => {};
    let unpublishDocument = async () => {};
    let unpublishObject = async () => {};
    let unpublishSelectedObjects = async () => {};
    let uploadFiles = async () => {};
    let photos = { isOpen: false, empty() {}, watchItem() {} };
    const {
      allVisible,
      clearSelection,
      isSelected,
      objectByUri,
      prepareDragSelection,
      pruneSelectionToVisible,
      selectAllVisible,
      selectedObjects,
      selectOnly,
      selectRangeTo,
      toggleSelected,
    } = createLibrarySelection({
      content: elements.content,
      // Photos says itself how many there are and what is chosen.
      renderFooter: () => { if (!photos.isOpen) renderFooter(); },
      state,
      visibleObjects,
    });
    const {
      handleBrowserPopState,
      installBrowserHistory,
      navigate,
      navigateBack,
      navigateForward,
      navigateUp,
      syncNavigationButtons,
    } = createLibraryNavigation({
      backButton: elements.backButton,
      forwardButton: elements.forwardButton,
      loadCurrentFolder: loadCurrentPlace,
      parentUri,
      rootForUri,
      searchInput: elements.search,
      setStatus,
      state,
      syncRouteChrome,
      upButton: elements.upButton,
    });
    const {
      renderUploads,
      setUploadProgress,
    } = createLibraryUploads({
      container: elements.uploadProgress,
      perf,
      state,
    });
    const {
      hideMenu,
      hideMenuIfTargetsHidden,
      menuAction,
      renderMenu,
    } = createLibraryMenu({
      allVisible,
      contextMenu: elements.contextMenu,
      perf,
      showError,
    });
    const {
      askSameName,
      bindDialogEvents,
      confirmDestructive,
      confirmPublish,
      hideDialog,
      hideDialogIfTargetsHidden,
      offerDownload,
      showObjectStatus,
      showProtectAndListDialog,
      showProperties,
      showPublishedLink,
      showSharedAccessReceipt,
    } = createLibraryDialog({
      allVisible,
      copyText: (...args) => copyText(...args),
      dialog: elements.dialog,
      hideMenu,
      objectByUri,
      onBeforeClose: () => revokePreviewUrl(),
      roots: () => state.roots,
    });
    ({
      closePreview,
      leaveFolder,
      previewObject,
      revokePreviewUrl,
      whileAwaited,
    } = createLibraryPreview({
      dialog: elements.dialog,
      downloadObjectRaw,
      hideDialog,
      providerApi,
      setStatus,
      showProperties,
      state,
    }));
    ({
      renderContent,
      renderFooter,
      revealObject,
      scheduleContentRender,
      syncContentViewMode,
      syncViewButtons,
    } = createLibraryRenderer({
      choosing: isAttachMode,
      currentFolderReadOnly,
      elements,
      isSelected,
      onItem: (item, object) => photos.watchItem(item, object),
      perf,
      releaseHiddenTargets,
      selectedObjects,
      state,
      visibleObjects,
    }));
    ({
      startCreateObject,
      startRename,
    } = createLibraryEditor({
      content: elements.content,
      loadCurrentFolder: () => loadCurrentPlace({ named: true }),
      providerApi,
      renderContent,
      revealObject,
      setObjects,
      setStatus,
      showError,
      state,
    }));
    const find = createLibraryFind({
      clearTimer: (timer) => window.clearTimeout(timer),
      fetch: (...args) => window.fetch(...args),
      getHomeToken: () => state.homeToken,
      providerApi,
      scheduleContentRender: () => scheduleContentRender(),
      setTimer: (run, wait) => window.setTimeout(run, wait),
      state,
    });
    ({
      scheduleLibraryEventRefresh,
      startLibraryEventStream,
      stopLibraryEventStream,
    } = createLibraryRealtime({
      applyFolderChanges,
      loadCurrentFolder: loadCurrentPlace,
      onShut: () => photos.empty(),
      parentUri,
      showError,
      state,
    }));
    ({
      canPasteInto,
      checkMyAccess,
      compressObjectToZip,
      compressSelectedObjectsToZip,
      copySelectedObjectsTo,
      copyPublishedLink,
      copyText,
      createFolder,
      createTextDocument,
      deleteObject,
      deleteSelectedObjects,
      documentsOf,
      downloadObject,
      downloadObjectAsZip,
      downloadSelectedObjects,
      downloadSelectedObjectsAsZip,
      downloadSharedFile,
      emptyTrash,
      extractArchiveObject,
      moveSelectedObjectsTo,
      openObject,
      openWithViewer,
      openInAnotherProgram,
      pasteClipboardTo,
      protectAndListObject,
      publishObject,
      publishSelectedObjects,
      repairObject,
      restoreObject,
      restoreSelectedObjects,
      setClipboard,
      shareAgain,
      showArchiveSupport,
      showStatusObject,
      trashObject,
      trashSelectedObjects,
      unpublishDocument,
      unpublishObject,
      unpublishSelectedObjects,
      uploadFiles,
    } = createLibraryActions({
      askSameName,
      clearSelection,
      closeSelf,
      confirmDestructive,
      confirmPublish,
      currentFolderReadOnly,
      deliverToTarget,
      documentsApi,
      downloadObjectRaw,
      loadCurrentFolder: loadCurrentPlace,
      loadRoots,
      navigate,
      offerDownload,
      openTarget,
      openOutside,
      previewObject,
      providerApi,
      renderUploads,
      selectedObjects,
      setStatus,
      setUploadProgress,
      showObjectStatus,
      showProtectAndListDialog,
      showProperties,
      showPublishedLink,
      showSharedAccessReceipt,
      startCreateObject,
      state,
      uploadObject: (...args) => {
        rootStateStale = true;
        return uploadObject(...args);
      },
      whileAwaited,
      writeResourceIdentifier: (identifier) =>
        homeClipboard.writeText(identifier, {
          purpose: "resource.identifier",
        }),
      writeResourceUri: (uri) =>
        homeClipboard.writeText(uri, { purpose: "resource.uri" }),
    }));
    photos = createLibraryPhotos({
      closePreview,
      elements,
      getHomeToken: () => state.homeToken,
      isAttachMode,
      onAdd: () => elements.photoInput.click(),
      onChoose: choosePhoto,
      onDownload: (photo) => downloadObject({ uri: photo.id, name: photo.name }),
      onDownloadMany: (chosen) => (chosen.length === 1
        ? downloadObject({ uri: chosen[0].id, name: chosen[0].name })
        : downloadPhotos(chosen)),
      onMenu: showMenuForPhoto,
      onTrash: (photo) => providerApi("trash", { uri: photo.id }),
      onTrashed: photosWentToTrash,
      setFooter(left, right) {
        elements.footerLeft.textContent = left;
        elements.footerRight.textContent = right;
      },
      setStatus,
      // Those on the screen and those kept for the way back to a folder. They are
      // drawn anew when a folder shows them again.
      takeFolderItems() {
        const items = new Set(elements.content.querySelectorAll(".item"));
        for (const { node } of state.objectNodeCache.values()) items.add(node);
        state.objectNodeCache.clear();
        return items;
      },
    });

    // A photo opens large, from its folder too. Everything else opens as before.
    const openAsBefore = openObject;
    openObject = async (object) => {
      const large = object && !isAttachMode() && !isWebSpaceUri(object.uri) && !isBlockedObject(object) && isPhotoName(object.name);
      if (large && await photos.openFile(object, visibleObjects(), inTrash(object))) return;
      return openAsBefore(object);
    };

    // The menu and the picker work on Library's own object of a photo.
    async function objectOfPhoto(photo) {
      const { object } = await providerApi("stat", { uri: photo.id });
      setObjects([object]);
      selectOnly(object.uri);
      return object;
    }

    async function choosePhoto(photo) {
      const object = await objectOfPhoto(photo);
      setStatus(say("library.name_is_chosen", { name: object.name }));
    }

    async function showMenuForPhoto(photo, x, y, open) {
      const object = await objectOfPhoto(photo);
      // A name is written in its folder, where the names stand.
      const capabilities = (object.capabilities || []).filter((name) => name !== "rename");
      const shown = { ...object, capabilities };
      setObjects([shown]);
      showMenuForObject(shown, x, y, [], open);
    }

    function photosWentToTrash(photos, results) {
      const text = say("library.moved_count_photos_to_trash", { count: photos.length, name: photos[0].name });
      setStatus(movedText(text, results));
      refreshRootState().catch(showError);
    }

    async function downloadPhotos(chosen) {
      setObjects(chosen.map((photo) => ({ uri: photo.id, name: photo.name, kind: "file", capabilities: ["download"] })));
      selectAllVisible();
      await downloadSelectedObjectsAsZip();
    }

    // Photos go to Pictures. Only the names that are taken there are looked up,
    // not the whole folder.
    async function addPhotos(files) {
      const list = Array.from(files || []).filter((file) => isPhotoName(file.name));
      const others = Array.from(files || []).filter((file) => !isPhotoName(file.name));
      const pictures = state.roots.find((root) => root.id === "pictures");
      if (!pictures) return;
      const names = [...new Set(list.map((file) => file.name))];
      const there = [];
      for (let at = 0; at < names.length; at += 6) {
        const found = names.slice(at, at + 6).map((name) => providerApi("stat", { uri: `${pictures.uri}/${name}` })
          .then(({ object }) => there.push(object), () => null));
        await Promise.all(found);
      }
      // A free name for one that is taken needs all the names of the folder.
      const free = there.length === 0 && names.length === list.length;
      await uploadFiles(list, pictures.uri, new Set(), free ? { there } : {});
      if (others.length) setStatus(say("library.name_is_no_photo_that_home_knows_open_its", { name: others[0].name }));
    }

    function isAttachMode() {
      return (
        state.mode === "attach" &&
        (state.returnTarget === "chat-room" || state.returnTarget === "browser")
      );
    }

    // Library's own sentences and the names in them are shown as they are.
    function setStatus(text) {
      const message = String(text || "").trim();
      elements.statusText.textContent = say.again(message);
      elements.statusText.classList.toggle("hidden", !message);
    }

    function attachStatusText() {
      return state.returnTarget === "browser"
        ? say("library.choose_an_item_for_browser")
        : say("library.choose_an_item_for_chat");
    }

    // Changes that Home tells while a listing is on its way.
    let listingsOnTheWay = 0;
    let changesMeanwhile = [];

    async function providerApi(op, payload) {
      if (op === "list") return listFolder({ ...payload, rows: true });
      const result = await runtimeProviderApi(op, payload);
      if (MUTATING_PROVIDER_OPS.has(op)) {
        state.folderCache.clear();
        state.folderPrefetches.clear();
        perf.folderCacheSize = 0;
        rootStateStale = true;
      }
      return result;
    }

    function setObjects(objects) {
      setLibraryObjects(state, objects);
    }

    function rootForUri(uri) {
      return activeRootForUri(uri) || state.roots[0] || null;
    }

    function activeRootForUri(uri) {
      return matchRoot(state.roots, uri);
    }

    // The open folder, or another one that a file goes to.
    function currentFolderReadOnly(uri = state.currentUri) {
      if (isTrashRootUri(uri) || isTrashUri(uri)) return true;
      if (!isWebSpaceUri(uri)) return false;
      const folderObject = (uri === state.currentUri && state.currentObject) || objectByUri(uri);
      return folderObject?.metadata?.readonly !== false;
    }

    function clampSidebarWidth(value) {
      const numeric = Number(value);
      if (!Number.isFinite(numeric)) return LIBRARY_SIDEBAR_WIDTH_DEFAULT;
      return Math.min(
        LIBRARY_SIDEBAR_WIDTH_MAX,
        Math.max(LIBRARY_SIDEBAR_WIDTH_MIN, Math.round(numeric)),
      );
    }

    // Only over `text`, when it is given: what was said meanwhile is news.
    function setFolderStatus(text) {
      if (text && elements.statusText.textContent !== text) return;
      if (isAttachMode()) {
        setStatus(attachStatusText());
        return;
      }
      setStatus("");
    }

    function syncSearchChrome() {
      const searchOpen = state.searchOpen || Boolean(state.query);
      elements.libraryShell.dataset.searchOpen = searchOpen ? "true" : "false";
      elements.toolbarSearch?.classList.toggle("open", searchOpen);
      elements.searchToggleButton.title = searchOpen ? say("library.hide_search") : say("library.search");
      elements.searchToggleButton.setAttribute("aria-label", searchOpen ? say("library.hide_search") : say("library.search"));
      elements.searchToggleButton.setAttribute("aria-pressed", searchOpen ? "true" : "false");
      elements.searchToggleButton.setAttribute("aria-expanded", searchOpen ? "true" : "false");
      elements.search.tabIndex = searchOpen ? 0 : -1;
      elements.search.setAttribute("aria-hidden", searchOpen ? "false" : "true");
    }

    function syncToolbarChrome() {
      const pickerMode = isAttachMode();
      const readOnly = currentFolderReadOnly();
      elements.libraryShell.dataset.place = photos.isOpen ? "photos" : "folder";
      elements.pickerActionButton.classList.toggle("hidden", !pickerMode);
      // New, Sort and Refresh live in the "…" menu. Who chooses a file for
      // another app has that one button; Add is in the menu there.
      elements.uploadButton.classList.toggle("hidden", pickerMode || readOnly);
      elements.newFolderButton.classList.toggle("hidden", true);
      elements.sortSelect.classList.toggle("hidden", true);
      elements.refreshButton.classList.toggle("hidden", true);
      elements.moreButton.classList.toggle("hidden", false);
      syncSearchChrome();
      syncHomeMenuManifest();
    }

    function syncModeChrome() {
      syncToolbarChrome();
      if (isAttachMode()) {
        elements.pickerActionButton.textContent =
          state.returnTarget === "browser" ? say("library.select_for_browser") : say("library.attach_to_chat");
        setStatus(attachStatusText());
        return;
      }
      setStatus(say("library.ready"));
    }

    function showToolbarMenu(button) {
      const rect = button.getBoundingClientRect();
      const selection = selectedObjects();
      // A finger on an iPhone or iPad has no other way to an item's actions.
      if (selection.length === 1) {
        showMenuForObject(selection[0], rect.left, rect.bottom + 8, ["-", ...folderActions(say("library.folder_properties"))]);
        return;
      }
      showBackgroundMenu(rect.left, rect.bottom + 8);
    }

    function toggleSearch() {
      const nextOpen = !(state.searchOpen || Boolean(state.query));
      state.searchOpen = nextOpen;
      if (!nextOpen) {
        elements.search.value = "";
        state.query = "";
        scheduleContentRender();
        find.look();
      }
      syncSearchChrome();
      syncHomeMenuManifest();
      if (nextOpen) {
        elements.search.focus({ preventScroll: true });
      } else {
        elements.searchToggleButton.focus({ preventScroll: true });
      }
    }

    function setSidebarWidth(width) {
      state.sidebarWidth = clampSidebarWidth(width);
      elements.libraryShell.style.setProperty("--library-sidebar-width", `${state.sidebarWidth}px`);
      elements.sidebarResizer?.setAttribute("aria-valuenow", String(state.sidebarWidth));
    }

    function beginSidebarResize(startEvent) {
      const startX = startEvent.clientX;
      const startWidth = state.sidebarWidth;
      const onMove = (moveEvent) => {
        setSidebarWidth(startWidth + elastosWords.along(moveEvent.clientX - startX));
      };
      const onUp = () => {
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        elements.libraryShell.dataset.sidebarResizing = "false";
      };
      elements.libraryShell.dataset.sidebarResizing = "true";
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp, { once: true });
    }

    function announceHomeChrome() {
      if (!state.homeToken || !homeOrigin || window.top === window || homeChromeReady) {
        return;
      }
      window.top.postMessage({ type: "home:app-ready", homeToken: state.homeToken }, homeOrigin);
      homeChromeReady = true;
      syncHomeMenuManifest();
    }

    function homeMenuManifest() {
      return [
        {
          title: say("library.file"),
          items: [{ label: say("library.close_window"), cmd: "__close-window" }],
        },
        {
          title: say("library.view"),
          items: [
            { label: say("library.refresh"), cmd: "refresh" },
            { label: state.searchOpen || state.query ? say("library.hide_search_2") : say("library.search"), cmd: "toggle-search" },
            { label: say("library.icon_view"), cmd: "view-grid" },
            { label: say("library.list_view"), cmd: "view-list" },
          ],
        },
      ];
    }

    function syncHomeMenuManifest() {
      if (!state.homeToken || !homeOrigin || window.top === window || !homeChromeReady) {
        return;
      }
      const menus = homeMenuManifest();
      const signature = JSON.stringify(menus);
      if (signature === lastHomeMenuManifestSignature) {
        return;
      }
      lastHomeMenuManifestSignature = signature;
      window.top.postMessage({
        type: "home:menu-manifest",
        homeToken: state.homeToken,
        menus,
      }, homeOrigin);
    }

    function handleMenuCommand(command) {
      if (command === "refresh") {
        refreshCurrentFolder().catch(showError);
        return;
      }
      if (command === "toggle-search") {
        toggleSearch();
        return;
      }
      if (command === "view-grid") {
        setView("grid");
        return;
      }
      if (command === "view-list") {
        setView("list");
      }
    }

    async function completeAttachPicker() {
      if (!isAttachMode()) return;
      const selection = selectedObjects();
      if (selection.length !== 1) {
        setStatus(
          state.returnTarget === "browser"
            ? say("library.select_one_library_item_for_browser")
            : say("library.select_one_library_item_for_chat_room"),
        );
        return;
      }
      await openObject(await find.whole(selection[0]));
    }

    async function loadRoots() {
      rootStateStale = false;
      const data = await providerApi("roots");
      state.roots = orderRoots(withPhotos(Array.isArray(data.roots) ? data.roots : []));
      if (!state.currentUri && state.roots.length) {
        const documents = state.roots.find((root) => root.id === "documents");
        const initialRoot = state.initialUri ? activeRootForUri(state.initialUri) : null;
        state.currentUri = initialRoot ? state.initialUri : (documents || state.roots[0]).uri;
      }
      renderPlaces();
    }

    // Photos is no folder. It stands where people look first, before the folders.
    function withPhotos(roots) {
      if (!roots.some((root) => root.id === "pictures")) return roots;
      const at = roots.findIndex((root) => root.id === "home") + 1;
      return roots.toSpliced(at, 0, { id: "photos", label: say("library.photos"), uri: PHOTOS_URI, kind: "photos" });
    }

    // Updates each root's item state in place and re-applies which places
    // show, without rebuilding the sidebar.
    async function refreshRootState() {
      rootStateStale = false;
      const data = await providerApi("roots");
      const fresh = new Map((Array.isArray(data.roots) ? data.roots : []).map((root) => [root.uri, root]));
      for (const root of state.roots) {
        if (fresh.has(root.uri)) root.metadata = fresh.get(root.uri).metadata;
      }
      syncPlacesActive();
    }

    function refreshCurrentFolder() {
      rootStateStale = true;
      return loadCurrentPlace();
    }

    function orderRoots(roots) {
      const rank = new Map(state.sidebarOrder.map((key, index) => [key, index]));
      return roots
        .map((root, index) => ({ root, index, key: rootKey(root) }))
        .sort((left, right) => {
          const leftRank = rank.has(left.key) ? rank.get(left.key) : Number.MAX_SAFE_INTEGER;
          const rightRank = rank.has(right.key) ? rank.get(right.key) : Number.MAX_SAFE_INTEGER;
          if (leftRank !== rightRank) return leftRank - rightRank;
          return left.index - right.index;
        })
        .map((entry) => entry.root);
    }

    function rootKey(root) {
      return root?.id || root?.uri || "";
    }

    function reorderPlace(sourceRootId, targetRootId, placement = "before") {
      if (!sourceRootId || !targetRootId || sourceRootId === targetRootId) return;
      const sourceIndex = state.roots.findIndex((root) => rootKey(root) === sourceRootId);
      const targetIndex = state.roots.findIndex((root) => rootKey(root) === targetRootId);
      if (sourceIndex < 0 || targetIndex < 0) return;
      const previousTops = capturePlaceTops();
      const [source] = state.roots.splice(sourceIndex, 1);
      const adjustedTargetIndex = state.roots.findIndex((root) => rootKey(root) === targetRootId);
      const insertIndex = placement === "after" ? adjustedTargetIndex + 1 : adjustedTargetIndex;
      state.roots.splice(insertIndex, 0, source);
      state.sidebarOrder = state.roots.map(rootKey).filter(Boolean);
      viewPreferenceStore.setItem("library.sidebarOrder", JSON.stringify(state.sidebarOrder));
      renderPlaces({ animateFrom: previousTops });
      syncPlacesActive();
      setStatus(say("library.sidebar_order_changed_in_this_window"));
    }

    async function listFolder(payload) {
      if (payload.ahead) return runtimeProviderApi("list", payload);
      listingsOnTheWay += 1;
      if (listingsOnTheWay === 1) changesMeanwhile = [];
      try {
        const data = await runtimeProviderApi("list", payload);
        // The listing has what was told meanwhile, or it was made too early.
        if (payload.uri === state.currentUri && Array.isArray(data.objects)
          && itemsAfter(data.objects, payload.uri, changesMeanwhile) !== data.objects) {
          scheduleLibraryEventRefresh();
        }
        return data;
      } finally {
        listingsOnTheWay -= 1;
      }
    }

    /** Shows what changed in the open folder. False when it has to be listed. */
    function applyFolderChanges(events) {
      if (listingsOnTheWay) {
        changesMeanwhile.push(...events);
        return true;
      }
      // A folder that did not open is asked for again.
      if (state.listedUri !== state.currentUri) return false;
      const objects = itemsAfter(state.objects, state.currentUri, events);
      if (!objects) return false;
      if (objects === state.objects) return true;
      state.folderCache.delete(state.currentUri);
      perf.folderCacheSize = state.folderCache.size;
      setObjects(objects);
      setFolderStatus();
      renderAll({ keepName: true });
      showPublishedDocuments(state.currentUri, state.loadSeq);
      return true;
    }

    // `quiet` reads the open folder again because something in it changed. What
    // Library said last and what is still there of the selection stay.
    // Photos looks after itself: Home tells it what is new.
    async function loadCurrentPlace(options = {}) {
      if (!isPhotosUri(state.currentUri)) {
        photos.hide?.();
        return loadCurrentFolder(options);
      }
      if (photos.isOpen) return undefined;
      state.loadSeq += 1;
      state.loading = false;
      state.currentObject = null;
      setObjects([]);
      state.selectedUris.clear();
      photos.show();
      if (rootStateStale) refreshRootState().catch(showError);
      if (state.mode === "browse") homeNavigation.setQuery({ uri: PHOTOS_URI });
      setFolderStatus("");
      renderAll();
      return undefined;
    }

    async function loadCurrentFolder(options = {}) {
      if (!state.currentUri) return;
      const loadSeq = ++state.loadSeq;
      if (rootStateStale) refreshRootState().catch(showError);
      const uri = state.currentUri;
      // The files of the folder before never stand under the name of this one.
      const known = state.objects.find((object) => object.uri === uri) || null;
      const sameFolder = state.listedUri === uri;
      if (!sameFolder) {
        state.listedUri = "";
        setObjects([]);
        state.selectedUris.clear();
      }
      const cached = options.useCache ? state.folderCache.get(uri) : null;
      let renderedCached = false;
      let renderAfterFetch = true;
      let listed = false;
      if (cached) {
        perf.folderCacheHits += 1;
        state.loading = false;
        state.currentObject = cached.object || null;
        state.listedUri = uri;
        setObjects(cached.objects);
        state.selectedUris.clear();
        setFolderStatus();
        renderAll();
        await runInitialObjectAction();
        renderedCached = true;
      } else if (!options.quiet) {
        state.loading = true;
        state.currentObject = known;
        setStatus(say("library.loading"));
      }
      try {
        const data = await providerApi("list", { uri });
        if (loadSeq !== state.loadSeq || uri !== state.currentUri) {
          return;
        }
        listed = true;
        const objects = Array.isArray(data.objects) ? data.objects : [];
        const currentObject = data.object || null;
        const nextCache = cacheFolderListing(state, perf, uri, objects, currentObject);
        state.currentObject = currentObject;
        if (state.mode === "browse" && currentObject?.uri === uri && isDirectory(currentObject)) {
          homeNavigation.setQuery({ uri });
        }
        if (renderedCached && cached.signature === nextCache.signature) {
          renderAfterFetch = false;
          return;
        }
        state.listedUri = uri;
        setObjects(objects);
        // A folder that opens at last does not go on saying that it did not.
        if (options.quiet && sameFolder) return;
        state.selectedUris.clear();
        setFolderStatus(options.quiet ? "" : say("library.loading"));
      } catch (error) {
        // The listing that was asked for last speaks for itself.
        if (loadSeq === state.loadSeq) throw error;
      } finally {
        if (loadSeq === state.loadSeq && uri === state.currentUri) {
          state.loading = false;
          if (renderAfterFetch) renderAll({ keepName: sameFolder && !options.named });
          if (listed) await showPublishedDocuments(uri, loadSeq);
          if (renderAfterFetch && loadSeq === state.loadSeq) await runInitialObjectAction();
          // Something changed here while words stand in the search field.
          if (state.query) find.look({ now: true });
        }
      }
    }

    async function showPublishedDocuments(uri, loadSeq) {
      if (state.mode !== "browse") return;
      try {
        const documents = await documentsOf(uri, state.objects);
        if (loadSeq === state.loadSeq && markPublishedDocuments(state.objects, documents)) renderAll({ keepName: true });
      } catch {
        // What Library said about the last action stays, when the folder is only read again.
        if (loadSeq === state.loadSeq && !elements.statusText.textContent) {
          setStatus(say("library.library_could_not_check_which_documents_are"));
        }
      }
    }

    async function runInitialObjectAction() {
      if (state.initialActionHandled || !state.initialObjectUri) {
        return;
      }
      const object = objectByUri(state.initialObjectUri)
        || (state.currentObject?.uri === state.initialObjectUri ? state.currentObject : null);
      if (!object) {
        return;
      }
      state.initialActionHandled = true;
      if (!state.selectedUris.size) selectOnly(object.uri);
      if (!state.initialAction) {
        return;
      }
      if (state.initialAction === "properties") {
        whileAwaited("", () => "opens", true).then((yes) => yes && showProperties(object)).catch(showError);
        return;
      }
      // Search of Home opens a file here that has no app of its own there.
      if (state.initialAction === "open") {
        await openObject(object);
        return;
      }
      if (state.initialAction === "empty-trash" && isTrashRootUri(object.uri)) {
        await emptyTrash();
        return;
      }
      if (state.initialAction === "download" && hasCapability(object, "download")) {
        try {
          await downloadObject(object);
        } catch (error) {
          showError(error);
        }
      }
    }

    function prefetchFolder(uri) {
      if (!uri || state.folderCache.has(uri) || state.folderPrefetches.has(uri)) {
        return Promise.resolve();
      }
      // Home leaves out a folder that takes long to read until it is opened.
      const promise = providerApi("list", { uri, ahead: true })
        .then((data) => data.later || cacheFolderListing(state, perf, uri, data.objects, data.object || null))
        .catch(() => null)
        .finally(() => {
          state.folderPrefetches.delete(uri);
        });
      state.folderPrefetches.set(uri, promise);
      return promise;
    }

    function scheduleRootPrefetch() {
      if (state.rootPrefetchStarted || !state.roots.length) return;
      state.rootPrefetchStarted = true;
      window.setTimeout(() => {
        // One after another: the folder that the person opens meanwhile is next.
        const ahead = async () => {
          for (const root of [...state.roots]) {
            if (root.uri !== state.currentUri && !isPhotosUri(root.uri)) await prefetchFolder(root.uri);
          }
        };
        ahead().catch(() => null);
      }, 50);
    }

    function renderAll({ keepName = false } = {}) {
      syncPlacesActive();
      renderBreadcrumbs();
      // Nothing takes away a name field while the person types in it. What
      // changed in the folder is drawn when the field closes.
      if (!keepName || !document.activeElement?.matches(".rename-input")) renderContent();
      if (!photos.isOpen) renderFooter();
      renderUploads();
      syncViewButtons();
      syncNavigationButtons();
      syncToolbarChrome();
    }

    function renderPlaces(options = {}) {
      perf.renderPlacesCount += 1;
      elements.places.innerHTML = "";
      const activeRoot = activeRootForUri(state.currentUri);
      for (const root of state.roots) {
        const active = activeRoot?.uri === root.uri;
        const button = document.createElement("button");
        button.className = active ? "place window-sidebar-item window-sidebar-item-active" : "place window-sidebar-item";
        button.type = "button";
        button.dataset.uri = root.uri;
        button.dataset.rootId = rootKey(root);
        button.dataset.active = active ? "true" : "false";
        button.setAttribute("aria-current", String(active));
        button.hidden = placeHidden(root, active);
        button.draggable = true;
        button.title = say("library.drag_to_reorder");
        button.innerHTML = `
          ${placeIconMarkup(root)}
          <span class="place-label">${escapeHtml(root.label)}</span>
        `;
        elements.places.appendChild(button);
      }
      if (options.animateFrom) animatePlaceReorder(options.animateFrom);
    }

    function capturePlaceTops() {
      return new Map(Array.from(elements.places.querySelectorAll(".place[data-root-id]"))
        .map((button) => [button.dataset.rootId, button.getBoundingClientRect().top]));
    }

    function animatePlaceReorder(previousTops) {
      if (window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) return;
      const animated = [];
      for (const button of elements.places.querySelectorAll(".place[data-root-id]")) {
        const previousTop = previousTops.get(button.dataset.rootId);
        if (typeof previousTop !== "number") continue;
        const delta = previousTop - button.getBoundingClientRect().top;
        if (Math.abs(delta) < 0.5) continue;
        button.style.transition = "none";
        button.style.transform = `translateY(${delta}px)`;
        button.style.willChange = "transform";
        animated.push(button);
      }
      if (!animated.length) return;
      perf.sidebarReorderAnimationCount = (perf.sidebarReorderAnimationCount || 0) + 1;
      window.requestAnimationFrame(() => {
        for (const button of animated) {
          button.style.transition = "transform 160ms cubic-bezier(0.2, 0.8, 0.2, 1)";
          button.style.transform = "";
          button.addEventListener("transitionend", () => {
            button.style.transition = "";
            button.style.willChange = "";
          }, { once: true });
        }
      });
    }

    function syncPlacesActive() {
      const activeRoot = activeRootForUri(state.currentUri);
      for (const button of elements.places.querySelectorAll(".place[data-uri]")) {
        const uri = button.dataset.uri || "";
        const active = activeRoot?.uri === uri;
        button.className = active ? "place window-sidebar-item window-sidebar-item-active" : "place window-sidebar-item";
        button.dataset.active = active ? "true" : "false";
        button.setAttribute("aria-current", String(active));
        button.hidden = placeHidden(state.roots.find((root) => root.uri === uri), active);
      }
    }

    // Library offers no Publish, so an empty Public place would only suggest
    // sharing: it shows while it holds items or is open.
    function placeHidden(root, active) {
      return root?.id === "public" && root.metadata?.empty !== false && !active;
    }

    function syncRouteChrome() {
      leaveFolder();
      syncPlacesActive();
      renderBreadcrumbs();
      if (!photos.isOpen) renderFooter();
      syncToolbarChrome();
    }

    function placeIcon(root) {
      const id = typeof root === "string" ? root : root?.id;
      if (id === "trash") {
        return root?.metadata?.empty === false ? "icons/trash-full.svg" : "icons/trash.svg";
      }
      return {
        home: "icons/sidebar-folder-home.svg",
        desktop: "icons/sidebar-folder-desktop.svg",
        documents: "icons/sidebar-folder-documents.svg",
        photos: "icons/sidebar-photos.svg",
        pictures: "icons/sidebar-folder-pictures.svg",
        videos: "icons/sidebar-folder-videos.svg",
        downloads: "icons/sidebar-folder.svg",
        public: "icons/sidebar-folder-public.svg",
        webspaces: "icons/sidebar-folder.svg",
      }[id] || "icons/sidebar-folder.svg";
    }

    function placeIconMarkup(root) {
      if (root?.id === "trash") {
        return iconPlaceholder(placeIcon(root), "place-icon window-sidebar-item-icon");
      }
      const mask = escapeHtml(placeIcon(root));
      return `<span class="place-icon place-icon-accent window-sidebar-item-icon" style="--place-mask: url('${mask}')"></span>`;
    }

    function renderBreadcrumbs() {
      elements.breadcrumbs.innerHTML = "";
      const crumbs = pathCrumbs(state.roots, state.currentUri);
      crumbs.forEach((crumb, index) => {
        if (index) elements.breadcrumbs.appendChild(pathSeparator());
        elements.breadcrumbs.appendChild(crumbButton(crumb.label, crumb.uri, index === crumbs.length - 1));
      });
    }

    function pathSeparator() {
      const separator = document.createElement("span");
      separator.className = "path-seperator";
      separator.textContent = "/";
      return separator;
    }

    function crumbButton(label, uri, current) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = current ? "crumb crumb-current" : "crumb";
      button.textContent = label;
      button.dataset.uri = uri;
      button.disabled = current;
      return button;
    }

    function visibleObjects() {
      return visibleObjectsForState(state);
    }

    // A redraw that hides items drops them from the selection and closes menus or dialogs bound to them (#441).
    function releaseHiddenTargets() {
      pruneSelectionToVisible();
      hideMenuIfTargetsHidden();
      hideDialogIfTargetsHidden();
    }

    // Home's own sheet asks with whom, sends the file and shows who has it.
    function shareWithPersonAction(object) {
      return menuAction(say("library.share_with_one_person"), () => {
        if (!shareFile(object.uri)) setStatus(say("library.open_library_from_home_to_share_a_file_with"));
      });
    }

    function showMenuForObject(object, x, y, moreActions = [], open = null) {
      if (!isSelected(object.uri)) {
        selectOnly(object.uri);
      }
      const selection = selectedObjects();
      if (object.found || selection.some((item) => item.found)) {
        Promise.all([...new Set([object, ...selection])].map(find.whole))
          .then(([whole]) => showMenuForObject(whole, x, y, moreActions, open)).catch(showError);
        return;
      }
      if (selection.length > 1) {
        showMenuForSelection(x, y);
        return;
      }
      const actions = [];
      if (isBlockedObject(object)) {
        actions.push(menuAction(say("library.properties"), () => showProperties(object)));
        renderMenu([...actions, ...moreActions], x, y, [object.uri]);
        return;
      }
      if (isDirectory(object)) {
        actions.push(menuAction(say("library.open"), () => navigate(object.uri)));
        if (!inTrash(object)) {
          actions.push(menuAction(say("library.open_in_new_window"), () => openTarget("library", { uri: object.uri })));
        }
      } else if (!isLink(object)) {
        actions.push(menuAction(
          isAttachMode()
            ? (state.returnTarget === "browser" ? say("library.select_for_browser") : say("library.attach_to_chat"))
            : say("library.open"),
          () => (open ? open() : openObject(object)),
        ));
        const viewers = viewerOptions(object);
        if (!isAttachMode() && viewers.length) {
          const openWith = viewers.map((viewer) => menuAction(viewer.label || viewer.id, () => openWithViewer(object, viewer.id)));
          // Without an app in Home, Open itself offers the copy.
          if (hasCapability(object, "download")) {
            openWith.push(menuAction(say("library.another_program"), () => openInAnotherProgram(object)));
          }
          actions.push(menuAction(say("library.open_with"), null, { children: openWith }));
        }
      }
      if (hasCapability(object, "download")) {
        actions.push(menuAction(say("library.download"), () => downloadObject(object)));
        if (isDirectory(object) && !isWebSpaceUri(object.uri)) {
          actions.push(menuAction(say("library.download_as_zip"), () => downloadObjectAsZip(object)));
        }
      }
      if (!inTrash(object) && hasCapability(object, "compress_archive")) {
        actions.push(menuAction(say("library.compress_to_zip"), () => compressObjectToZip(object)));
      }
      if (!inTrash(object)) {
        if (!isDirectory(object)) {
          if (canShareWithPerson(object)) actions.push(shareWithPersonAction(object));
          if (hasCapability(object, "extract_archive")) {
            actions.push(menuAction(say("library.extract_here"), () => extractArchiveObject(object)));
          } else if (isPolicyGatedArchive(object)) {
            actions.push(menuAction(say("library.archive_support"), () => showArchiveSupport(object)));
          }
          if (object.published && isProtectedContent(object)) {
            // Protected content keeps its own status and repair actions.
            actions.push(menuAction(say("library.status"), () => showStatusObject(object)));
            if (hasCapability(object, "repair")) actions.push(menuAction(say("library.repair"), () => repairObject(object)));
            if (object.shared) actions.push(menuAction(say("library.check_my_access"), () => checkMyAccess(object)));
            if (hasCapability(object, "unpublish")) actions.push(menuAction(say("library.unpublish"), () => unpublishObject(object)));
          } else if (object.published) {
            if (isSharingBroken(object)) {
              if (hasCapability(object, "repair")) actions.push(menuAction(say("library.share_again"), () => shareAgain(object)));
            } else if (publishedLink(object)) {
              actions.push(menuAction(say("library.copy_link"), () => copyPublishedLink(object)));
            }
            if (hasCapability(object, "unpublish")) actions.push(menuAction(say("library.stop_sharing"), () => unpublishObject(object)));
          } else {
            if (canPublishObject(object)) actions.push(menuAction(say("library.share_with_contacts"), () => publishObject(object)));
            if (isRuntimeCustodyProtectable(object)) {
              actions.push(menuAction(say("library.protect_and_list"), () => protectAndListObject(object)));
            }
          }
          if (object.published_document) actions.push(menuAction(say("library.unpublish"), () => unpublishDocument(object)));
        }
        actions.push("-");
        if (hasCapability(object, "move")) actions.push(menuAction(say("library.cut"), () => setClipboard("move", [object])));
        if (hasCapability(object, "copy")) actions.push(menuAction(say("library.copy"), () => setClipboard("copy", [object])));
        if (isDirectory(object) && canPasteInto(object.uri)) {
          actions.push(menuAction(say("library.paste_into_folder"), () => pasteClipboardTo(object.uri)));
        }
        actions.push("-");
        if (hasCapability(object, "trash")) actions.push(menuAction(say("library.delete"), () => trashObject(object)));
        if (hasCapability(object, "delete_permanently")) actions.push(menuAction(say("library.delete_permanently_2"), () => deleteObject(object)));
        if (hasCapability(object, "rename")) actions.push(menuAction(say("library.rename"), () => startRename(object)));
      }
      if (inTrash(object)) {
        if (hasCapability(object, "restore")) actions.push(menuAction(say("library.restore"), () => restoreObject(object)));
        if (hasCapability(object, "delete_permanently")) actions.push(menuAction(say("library.delete_permanently_2"), () => deleteObject(object)));
      }
      actions.push("-");
      actions.push(menuAction(say("library.properties"), () => showProperties(object)));
      renderMenu([...actions, ...moreActions], x, y, [object.uri]);
    }

    function isPolicyGatedArchive(object) {
      return object?.metadata?.archive_support?.status === "policy_gated_unsupported_archive_family";
    }

    function showPlaceMenu(uri, x, y) {
      const root = state.roots.find((entry) => entry.uri === uri);
      if (!root) {
        hideMenu();
        return;
      }
      const actions = [
        menuAction(say("library.open"), () => navigate(root.uri)),
        menuAction(say("library.open_in_new_window"), () => openTarget("library", { uri: root.uri })),
      ];
      if (root.id === "trash" && root.metadata?.empty === false) {
        actions.push("-");
        actions.push(menuAction(say("library.empty_trash_2"), emptyTrash));
      }
      renderMenu(actions, x, y);
    }

    function showMenuForSelection(x, y) {
      const actions = [];
      const objects = selectedObjects();
      const files = objects.filter((object) => !isDirectory(object) && !inTrash(object) && !isBlockedObject(object));
      const published = files.filter((object) => object.published);
      const trash = objects.filter(inTrash);
      const active = objects.filter((object) => !inTrash(object) && !isBlockedObject(object));
      const downloadable = active.filter((object) => !isWebSpaceUri(object.uri) && hasCapability(object, "download"));
      const compressible = active.filter((object) => !isWebSpaceUri(object.uri) && hasCapability(object, "compress_archive"));
      const permanentlyDeletable = trash.length || active.some((object) => hasCapability(object, "delete_permanently"));
      if (downloadable.length > 1 && downloadable.length === active.length) {
        actions.push(menuAction(say("library.download_selected"), downloadSelectedObjects));
        actions.push(menuAction(say("library.download_selected_as_zip"), downloadSelectedObjectsAsZip));
      }
      if (
        compressible.length > 1 &&
        compressible.length === active.length &&
        compressible.every((object) => parentUri(object.uri) === parentUri(compressible[0].uri))
      ) {
        actions.push(menuAction(say("library.compress_selected_to_zip"), compressSelectedObjectsToZip));
      }
      if (files.some(canPublishObject)) actions.push(menuAction(say("library.share_selected_with_contacts"), publishSelectedObjects));
      if (published.some((object) => hasCapability(object, "unpublish"))) actions.push(menuAction(say("library.stop_sharing_selected"), unpublishSelectedObjects));
      if (active.length) actions.push("-");
      if (active.some((object) => hasCapability(object, "move"))) actions.push(menuAction(say("library.cut"), () => setClipboard("move", active)));
      if (active.some((object) => hasCapability(object, "copy"))) actions.push(menuAction(say("library.copy"), () => setClipboard("copy", active)));
      if (active.some((object) => hasCapability(object, "trash"))) actions.push(menuAction(say("library.delete"), trashSelectedObjects));
      if (trash.length) actions.push(menuAction(say("library.restore"), restoreSelectedObjects));
      if (permanentlyDeletable) actions.push(menuAction(say("library.delete_permanently_2"), deleteSelectedObjects));
      renderMenu(actions, x, y, objects.map((object) => object.uri));
    }

    function showBackgroundMenu(x, y) {
      renderMenu(folderActions(say("library.properties")), x, y);
    }

    function folderActions(propertiesLabel) {
      const readOnly = currentFolderReadOnly();
      const actions = [];
      // A finger chooses a file and then this menu: it cannot open the file's own.
      const [chosen, ...others] = selectedObjects();
      if (chosen && !others.length && canShareWithPerson(chosen)) actions.push(shareWithPersonAction(chosen), "-");
      actions.push(menuAction(say("library.sort_by"), null, {
        children: [
          menuAction(say("library.name"), () => setSort("name"), { checked: state.sort === "name" }),
          menuAction(say("library.date_modified"), () => setSort("modified"), { checked: state.sort === "modified" }),
          menuAction(say("library.type"), () => setSort("type"), { checked: state.sort === "type" }),
          menuAction(say("library.size"), () => setSort("size"), { checked: state.sort === "size" }),
          "-",
          menuAction(say("library.ascending"), () => setSortOrder("asc"), { checked: state.sortOrder !== "desc" }),
          menuAction(say("library.descending"), () => setSortOrder("desc"), { checked: state.sortOrder === "desc" }),
        ],
      }));
      actions.push(menuAction(say("library.view"), null, {
        children: [
          menuAction(say("library.icons"), () => setView("grid"), { checked: state.view !== "list" }),
          menuAction(say("library.details"), () => setView("list"), { checked: state.view === "list" }),
        ],
      }));
      actions.push("-");
      actions.push(menuAction(say("library.refresh"), refreshCurrentFolder));
      actions.push(menuAction(say("library.show_hidden"), () => toggleShowHidden(), { checked: state.showHidden }));
      actions.push("-");
      if (!readOnly) {
        actions.push(menuAction(say("library.new"), null, {
          children: [
            menuAction(say("library.folder"), createFolder),
            menuAction(say("library.text_document"), createTextDocument),
          ],
        }));
        actions.push("-");
      }
      if (canPasteInto(state.currentUri)) actions.push(menuAction(say("library.paste"), () => pasteClipboardTo(state.currentUri)));
      if (!readOnly) actions.push(menuAction(say("library.upload_here"), () => elements.fileInput.click()));
      actions.push("-");
      if (!isAttachMode()) actions.push(menuAction(say("library.what_you_share"), () => {
        if (!shareFile("")) setStatus(say("library.open_library_from_home_to_see_what_you_share"));
      }));
      actions.push(menuAction(propertiesLabel, () => showFolderProperties()));
      return actions;
    }

    async function showFolderProperties() {
      const uri = state.currentUri;
      const object = (await whileAwaited("", () => providerApi("stat", { uri })))?.object;
      const root = state.roots.find((entry) => entry.uri === uri);
      if (object) showProperties(root ? { ...object, name: root.label } : object);
    }

    function setSort(sort) {
      state.sort = sort || "name";
      elements.sortSelect.value = state.sort;
      viewPreferenceStore.setItem("library.sort", state.sort);
      scheduleContentRender();
    }

    function setSortOrder(order) {
      state.sortOrder = order === "desc" ? "desc" : "asc";
      viewPreferenceStore.setItem("library.sortOrder", state.sortOrder);
      scheduleContentRender();
    }

    function toggleShowHidden() {
      state.showHidden = !state.showHidden;
      viewPreferenceStore.setItem("library.showHidden", String(state.showHidden));
      scheduleContentRender();
    }

    function setView(view) {
      state.view = view === "list" ? "list" : "grid";
      viewPreferenceStore.setItem("library.view", state.view);
      syncContentViewMode();
      syncViewButtons();
      renderFooter();
      syncHomeMenuManifest();
    }

    function showError(error) {
      console.error(error);
      setStatus(homeErrorText(error));
    }

    function bindEvents() {
      elements.pickerActionButton.addEventListener("click", () => {
        completeAttachPicker().catch(showError);
      });
      elements.searchToggleButton.addEventListener("click", () => {
        toggleSearch();
      });
      elements.photosAddButton.addEventListener("click", () => elements.photoInput.click());
      elements.photoInput.addEventListener("change", () => {
        addPhotos(elements.photoInput.files).catch(showError);
        elements.photoInput.value = "";
      });
      elements.photos.addEventListener("dragover", (event) => {
        if (!Array.from(event.dataTransfer?.types || []).includes("Files")) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
      });
      elements.photos.addEventListener("drop", (event) => {
        if (!event.dataTransfer?.files?.length) return;
        event.preventDefault();
        addPhotos(event.dataTransfer.files).catch(showError);
      });
      elements.moreButton.addEventListener("click", (event) => {
        event.stopPropagation();
        showToolbarMenu(elements.moreButton);
      });
      elements.sidebarResizer?.addEventListener("pointerdown", (event) => {
        event.preventDefault();
        beginSidebarResize(event);
      });
      elements.sidebarResizer?.addEventListener("keydown", (event) => {
        if (event.key === "ArrowLeft") {
          event.preventDefault();
          setSidebarWidth(state.sidebarWidth - elastosWords.along(16));
          return;
        }
        if (event.key === "ArrowRight") {
          event.preventDefault();
          setSidebarWidth(state.sidebarWidth + elastosWords.along(16));
        }
      });
      window.addEventListener("message", (event) => {
        if (event.origin !== "null" || event.source !== window.parent) {
          return;
        }
        const message = event.data;
        if (message?.type !== "elastos:menu-command" || typeof message.cmd !== "string") {
          return;
        }
        handleMenuCommand(message.cmd);
      });
      const wholeFirst = (act) => find.wholeFirst(selectedObjects, act);
      bindLibraryEvents({
        bindDialogEvents,
        choosing: isAttachMode,
        clearSelection,
        copySelectedObjectsTo: wholeFirst(copySelectedObjectsTo),
        createFolder,
        elements,
        handleBrowserPopState,
        hideDialog,
        hideMenu,
        lookInAllPlaces: () => find.look(),
        refreshCurrentFolder,
        moveSelectedObjectsTo: wholeFirst(moveSelectedObjectsTo),
        navigate,
        navigateBack,
        navigateForward,
        navigateUp,
        objectByUri,
        openObject: (object) => find.whole(object).then(openObject),
        prepareDragSelection,
        publishObject: (object) => find.whole(object).then(publishObject),
        reorderPlace,
        scheduleContentRender,
        selectAllVisible,
        selectedObjects,
        selectOnly,
        selectRangeTo,
        setSort,
        setView,
        deleteSelectedObjects: wholeFirst(deleteSelectedObjects),
        showBackgroundMenu,
        showError,
        showMenuForObject,
        showPlaceMenu,
        startRename: (object) => find.whole(object).then(startRename).catch(showError),
        state,
        stopLibraryEventStream,
        toggleSelected,
        trashSelectedObjects: wholeFirst(trashSelectedObjects),
        // Photos is no folder. What comes there goes to Pictures.
        uploadFiles: (files, uri = "", folders) => (
          isPhotosUri(uri || state.currentUri) ? addPhotos(files) : uploadFiles(files, uri, folders)
        ),
      });
    }

    // Search of Home leads here with its words when it found many files.
    function startWithWords() {
      if (!state.initialFind || state.query) return;
      state.searchOpen = true;
      state.query = state.initialFind;
      elements.search.value = state.initialFind;
      syncSearchChrome();
      scheduleContentRender();
      find.look({ now: true });
    }

    async function boot() {
      setSidebarWidth(state.sidebarWidth);
      if (!state.homeToken) {
        elements.lockedShell.classList.remove("hidden");
        return;
      }
      elements.libraryShell.classList.remove("hidden");
      elements.content.dataset.view = state.view;
      syncModeChrome();
      bindEvents();
      announceHomeChrome();
      const sharedCid = state.mode === "browse" && queryParams.get("cid");
      // Only a link to a shared file needs this view.
      const sharedView = sharedCid ? import("./shared-file.js?v=shared-size-20261122") : null;
      sharedView?.catch(() => {});
      const open = async () => {
        try {
          await loadRoots();
          installBrowserHistory();
          await loadCurrentPlace();
          startWithWords();
          scheduleRootPrefetch();
          startLibraryEventStream();
        } catch (error) {
          showError(error);
          elements.content.innerHTML = `<div class="empty"><div><h2>${say("library.library_could_not_open")}</h2><p>${say("library.close_library_and_try_again")}</p></div></div>`;
        }
        return sharedView;
      };
      if (!sharedCid) return open();
      const view = await whileAwaited("", open, true);
      if (!view) {
        setStatus(say("library.the_shared_file_did_not_open_because_you_went"));
        return;
      }
      const sharedName = view.sharedFileName(queryParams.get("name"));
      elements.dialog.innerHTML = view.sharedFileMarkup(sharedCid, queryParams.get("size"));
      elements.dialog.classList.remove("hidden");
      elements.dialog.querySelector("[data-shared-download]").addEventListener("click", () => {
        setStatus(say("library.downloading_shared_file"));
        downloadSharedFile(sharedCid, sharedName)
          .then(() => setStatus(say("library.downloaded_the_shared_file")))
          .catch(showError);
      });
      setStatus(say("library.shared_file_is_ready_to_download"));
    }

    boot().catch(showError);
