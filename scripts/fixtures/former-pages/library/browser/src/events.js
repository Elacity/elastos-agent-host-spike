import "../words.js";
import {
  inTrash,
  isDirectory,
} from "./model.js?v=home-sixth-1";
import { isPhotosUri } from "./photo-model.js";

// A second tap by habit, this soon after the first, opens nothing more.
const SECOND_TAP_MS = 500;

export function bindLibraryEvents({
  bindDialogEvents,
  choosing = () => false,
  clearSelection,
  copySelectedObjectsTo,
  createFolder,
  elements,
  handleBrowserPopState,
  hideDialog,
  hideMenu,
  lookInAllPlaces,
  moveSelectedObjectsTo,
  navigate,
  navigateBack,
  navigateForward,
  navigateUp,
  objectByUri,
  openObject,
  prepareDragSelection,
  publishObject,
  refreshCurrentFolder,
  reorderPlace,
  scheduleContentRender,
  selectAllVisible,
  selectRangeTo,
  selectedObjects,
  selectOnly,
  setSort,
  setView,
  deleteSelectedObjects,
  showBackgroundMenu,
  showError,
  showMenuForObject,
  showPlaceMenu,
  startRename,
  state,
  stopLibraryEventStream,
  toggleSelected,
  trashSelectedObjects,
  uploadFiles,
}) {
  let draggingPlaceId = "";
  // A drop acts on what is selected in this window, so only a drag that began
  // here may act. Items of another Library window, or text, name nothing here.
  const ownDragType = `application/x-elastos-library-drag-${Math.random().toString(36).slice(2)}`;
  const isOwnDrag = (event) => dataTransferHasType(event.dataTransfer, ownDragType);

  function selectItem(uri, event) {
    if (event.shiftKey) {
      selectRangeTo(uri, event.metaKey || event.ctrlKey);
    } else if (event.metaKey || event.ctrlKey) {
      toggleSelected(uri);
    } else {
      selectOnly(uri);
    }
  }
  let lastOpenedAt = -SECOND_TAP_MS;
  let menuOpener = null;
  // The first press of a double press can bring a button under the pointer.
  // The second one is then still meant for the file.
  let pressBeganOnButton = false;

  const onPhone = () => document.documentElement?.dataset.elFormFactor === "phone";
  // Pressed with a key, the menu takes the keyboard; Escape gives it back.
  const openMenuOf = (button, object, byKey) => {
    const rect = button.getBoundingClientRect();
    showMenuForObject(object, rect.right, rect.bottom + 4);
    elements.contextMenu.style.left = `${Math.max(8, rect.right - elements.contextMenu.offsetWidth)}px`;
    menuOpener = byKey ? button : null;
    if (byKey) elements.contextMenu.querySelector("button:not([disabled])")?.focus();
  };

  elements.sidebar?.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    event.stopPropagation();
    hideMenu();
  });
  elements.places.addEventListener("click", (event) => {
    const button = event.target.closest(".place");
    if (button?.dataset.uri) {
      navigate(button.dataset.uri).catch(showError);
    }
  });
  elements.places.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    event.stopPropagation();
    const button = event.target.closest(".place");
    if (button?.dataset.uri) {
      showPlaceMenu(button.dataset.uri, event.clientX, event.clientY);
      return;
    }
    hideMenu();
  });
  elements.places.addEventListener("dragstart", (event) => {
    const button = event.target.closest(".place");
    if (!button?.dataset.rootId) return;
    draggingPlaceId = button.dataset.rootId;
    button.classList.add("window-sidebar-item-dragging");
    elements.places.dataset.reordering = "true";
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("application/x-elastos-library-root-id", draggingPlaceId);
    event.dataTransfer.setData("text/plain", button.dataset.uri || "");
  });
  elements.places.addEventListener("dragover", (event) => {
    const button = event.target.closest(".place");
    if (button?.dataset.rootId && dataTransferHasType(event.dataTransfer, "application/x-elastos-library-root-id")) {
      event.preventDefault();
      event.dataTransfer.dropEffect = "move";
      markPlaceDropTarget(elements, button, event);
      return;
    }
    if (!isOwnDrag(event)) return;
    if (button?.dataset.rootId === "trash" && selectedObjects().some((object) => !inTrash(object))) {
      event.preventDefault();
      event.dataTransfer.dropEffect = "move";
      return;
    }
    // Photos is no folder that a file can go to.
    if (button?.dataset.uri && !isPhotosUri(button.dataset.uri) && selectedObjects().length) {
      event.preventDefault();
      event.dataTransfer.dropEffect = event.altKey ? "copy" : "move";
    }
  });
  elements.places.addEventListener("dragleave", (event) => {
    const button = event.target.closest(".place");
    if (button && !button.contains(event.relatedTarget)) {
      delete button.dataset.dropPosition;
    }
  });
  elements.places.addEventListener("drop", (event) => {
    const button = event.target.closest(".place");
    const sourceRootId = event.dataTransfer?.getData("application/x-elastos-library-root-id") || draggingPlaceId;
    if (button?.dataset.rootId && sourceRootId) {
      event.preventDefault();
      reorderPlace(sourceRootId, button.dataset.rootId, placeDropPosition(button, event));
      clearPlaceDropTargets(elements);
      draggingPlaceId = "";
      return;
    }
    if (!isOwnDrag(event)) return;
    if (button?.dataset.rootId === "trash" && selectedObjects().some((object) => !inTrash(object))) {
      event.preventDefault();
      trashSelectedObjects().catch(showError);
      return;
    }
    if (!button?.dataset.uri || isPhotosUri(button.dataset.uri) || !selectedObjects().length) return;
    event.preventDefault();
    const action = event.altKey ? copySelectedObjectsTo : moveSelectedObjectsTo;
    action(button.dataset.uri).catch(showError);
  });
  elements.places.addEventListener("dragend", () => {
    draggingPlaceId = "";
    clearPlaceDropTargets(elements);
  });
  elements.breadcrumbs.addEventListener("click", (event) => {
    const button = event.target.closest(".crumb");
    if (button?.dataset.uri) {
      navigate(button.dataset.uri).catch(showError);
    }
  });
  elements.search.addEventListener("input", () => {
    state.query = elements.search.value || "";
    scheduleContentRender();
    lookInAllPlaces();
  });
  elements.sortSelect.addEventListener("change", () => {
    setSort(elements.sortSelect.value || "name");
  });
  elements.backButton.addEventListener("click", () => navigateBack().catch(showError));
  elements.forwardButton.addEventListener("click", () => navigateForward().catch(showError));
  elements.upButton.addEventListener("click", () => navigateUp().catch(showError));
  elements.refreshButton.addEventListener("click", () => refreshCurrentFolder().catch(showError));
  elements.gridButton.addEventListener("click", () => setView("grid"));
  elements.listButton.addEventListener("click", () => setView("list"));
  elements.uploadButton.addEventListener("click", () => elements.fileInput.click());
  elements.newFolderButton.addEventListener("click", () => createFolder().catch(showError));
  elements.fileInput.addEventListener("change", () => {
    uploadFiles(elements.fileInput.files).catch(showError);
    elements.fileInput.value = "";
  });
  elements.content.addEventListener("click", (event) => {
    if (isNameEditorTarget(event.target)) return;
    const start = event.target.closest("[data-empty-action]")?.dataset.emptyAction;
    if (start === "add") {
      elements.fileInput.click();
      return;
    }
    if (start === "folder") {
      createFolder().catch(showError);
      return;
    }
    const item = event.target.closest(".item");
    if (!item?.dataset.uri) {
      clearSelection();
      return;
    }
    const object = objectByUri(item.dataset.uri);
    const action = event.target.closest("[data-item-action]");
    if (event.detail < 2) pressBeganOnButton = !!action;
    if (action && object) {
      event.stopPropagation();
      if (event.detail > 1) return;
      if (action.dataset.itemAction === "menu") openMenuOf(action, object, event.detail === 0);
      else (action.dataset.itemAction === "share" ? publishObject : openObject)(object).catch(showError);
      return;
    }
    // On a phone one tap opens. Who chooses a file for another app marks it
    // first and says so with the button above.
    if (onPhone() && object && (!choosing() || isDirectory(object))) {
      if (event.timeStamp - lastOpenedAt < SECOND_TAP_MS) return;
      lastOpenedAt = event.timeStamp;
      openObject(object).catch(showError);
      return;
    }
    item.focus({ preventScroll: true });
    selectItem(item.dataset.uri, event);
  });
  elements.content.addEventListener("dblclick", (event) => {
    if (isNameEditorTarget(event.target) || pressBeganOnButton) return;
    if (onPhone() && !choosing()) return;
    const item = event.target.closest(".item");
    const object = item ? objectByUri(item.dataset.uri) : null;
    if (object) openObject(object).catch(showError);
  });
  elements.content.addEventListener("contextmenu", (event) => {
    if (isNameEditorTarget(event.target)) return;
    event.preventDefault();
    menuOpener = null;
    const item = event.target.closest(".item");
    const object = item ? objectByUri(item.dataset.uri) : null;
    if (object) {
      showMenuForObject(object, event.clientX, event.clientY);
    } else {
      clearSelection();
      showBackgroundMenu(event.clientX, event.clientY);
    }
  });
  elements.content.addEventListener("dragstart", (event) => {
    const item = event.target.closest(".item");
    if (!item?.dataset.uri) return;
    prepareDragSelection(item.dataset.uri, item);
    event.dataTransfer.effectAllowed = "copyMove";
    event.dataTransfer.setData(ownDragType, "1");
    event.dataTransfer.setData("application/x-elastos-library-uris", JSON.stringify(selectedObjects().map((object) => object.uri)));
    event.dataTransfer.setData("text/plain", item.dataset.uri);
  });
  elements.content.addEventListener("dragover", (event) => {
    const item = event.target.closest(".item");
    const object = item ? objectByUri(item.dataset.uri) : null;
    const hasFiles = holdsFiles(event.dataTransfer);
    if (hasFiles || (isOwnDrag(event) && object && isDirectory(object) && selectedObjects().length)) {
      event.preventDefault();
      event.dataTransfer.dropEffect = hasFiles || event.altKey ? "copy" : "move";
    }
  });
  elements.content.addEventListener("drop", (event) => {
    event.preventDefault();
    const files = event.dataTransfer?.files;
    const item = event.target.closest(".item");
    const object = item ? objectByUri(item.dataset.uri) : null;
    if (files?.length) {
      uploadFiles(files, isDirectory(object) ? object.uri : "", droppedFolders(event.dataTransfer)).catch(showError);
      return;
    }
    if (isOwnDrag(event) && object && isDirectory(object) && selectedObjects().length) {
      const action = event.altKey ? copySelectedObjectsTo : moveSelectedObjectsTo;
      action(object.uri).catch(showError);
    }
  });
  // The whole window takes files. Over a place they go to that place, over a
  // folder into it, and anywhere else into the folder that is open.
  const placeForFiles = (event) => event.target?.closest?.(".place")?.dataset.uri || "";
  const showFilesOver = (over) => {
    if (elements.libraryShell) elements.libraryShell.dataset.filesOver = over ? "true" : "false";
  };
  window.addEventListener("dragover", (event) => {
    if (!holdsFiles(event.dataTransfer)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
    showFilesOver(true);
  });
  window.addEventListener("dragleave", (event) => {
    if (!event.relatedTarget) showFilesOver(false);
  });
  window.addEventListener("drop", (event) => {
    showFilesOver(false);
    const files = event.dataTransfer?.files;
    if (!files?.length || event.defaultPrevented) return;
    event.preventDefault();
    uploadFiles(files, placeForFiles(event), droppedFolders(event.dataTransfer)).catch(showError);
  });
  document.addEventListener("click", (event) => {
    if (!event.target.closest(".context-menu")) {
      hideMenu();
    }
  });
  bindDialogEvents();
  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      const opener = isMenuOpen(elements) && menuOpener?.isConnected ? menuOpener : null;
      hideMenu();
      opener?.focus();
      hideDialog();
      clearSelection();
      return;
    }
    const editable = event.target.closest?.("input, textarea, select, [contenteditable='true']");
    const itemShortcutTarget = isItemShortcutTarget(event.target, elements);
    const shortcutSurfaceReady = itemShortcutTarget && !editable && !isDialogOpen(elements) && !isMenuOpen(elements);
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a" && shortcutSurfaceReady) {
      event.preventDefault();
      selectAllVisible();
    }
    if (event.key === "F2" && !editable) {
      if (!itemShortcutTarget || isDialogOpen(elements) || isMenuOpen(elements)) return;
      const objects = selectedObjects();
      if (objects.length === 1) {
        event.preventDefault();
        startRename(objects[0]);
      }
    }
    // The arrow keys choose as they go, because Delete and F2 act on what is
    // chosen; with Shift they take the way there along.
    if (shortcutSurfaceReady && !event.ctrlKey && !event.metaKey && !event.altKey) {
      const items = [...elements.content.querySelectorAll(".item")];
      const next = window.elastosKeyboard?.next(event.key, event.target.closest(".item"), items);
      if (next) {
        event.preventDefault();
        next.focus({ preventScroll: true });
        next.scrollIntoView({ block: "nearest" });
        if (event.shiftKey) selectRangeTo(next.dataset.uri);
        else selectOnly(next.dataset.uri);
      }
    }
    // A button on a file takes its own keys.
    const onButton = Boolean(event.target.closest?.("button"));
    const focusedUri = shortcutSurfaceReady && !onButton ? event.target.closest(".item")?.dataset.uri : "";
    if (event.key === " " && focusedUri) {
      event.preventDefault();
      selectItem(focusedUri, event);
    }
    if (event.key === "Enter" && shortcutSurfaceReady && !onButton) {
      const selected = selectedObjects();
      // An item that the person has just taken out of a selection stays out of it.
      const takenOut = selected.length && state.selectionAnchorUri === focusedUri;
      if (focusedUri && !takenOut && !selected.some((object) => object.uri === focusedUri)) {
        selectOnly(focusedUri);
      }
      const objects = selectedObjects();
      if (objects.length) {
        event.preventDefault();
        openSelectedObjects(objects, (object) => { hideDialog(); return openObject(object); }, showError).then(() => {
          // In a folder the keyboard goes on at its first item, and in an empty one at the way back.
          if (document.activeElement !== document.body) return;
          (elements.content.querySelector(".item") || elements.upButton)?.focus?.({ preventScroll: true });
        });
      }
    }
    if (event.key === "Delete" && shortcutSurfaceReady) {
      const objects = selectedObjects();
      if (objects.length) {
        event.preventDefault();
        const hasTrash = objects.some(inTrash);
        const action = event.shiftKey || hasTrash ? deleteSelectedObjects : trashSelectedObjects;
        action().catch(showError);
      }
    }
    if ((event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) && shortcutSurfaceReady) {
      event.preventDefault();
      const object = selectedObjects()[0];
      if (object) {
        showKeyboardObjectMenu(elements, object, showMenuForObject);
      } else {
        showKeyboardBackgroundMenu(elements, showBackgroundMenu);
      }
    }
  });
  window.addEventListener("popstate", (event) => {
    handleBrowserPopState(event).catch(showError);
  });
  window.addEventListener("beforeunload", () => {
    stopLibraryEventStream();
  });
}

// The browser's own word for files of the device, the same in every language.
function holdsFiles(dataTransfer) {
  return Array.from(dataTransfer?.types || []).includes("Files");
}

function dataTransferHasType(dataTransfer, type) {
  return Array.from(dataTransfer?.types || []).includes(type);
}

// Which of the dropped files are folders. Only the drop itself can tell.
function droppedFolders(dataTransfer) {
  const items = Array.from(dataTransfer.items || []).filter((item) => item.kind === "file");
  return new Set(Array.from(dataTransfer.files).filter((_, index) => items[index]?.webkitGetAsEntry?.()?.isDirectory));
}

function markPlaceDropTarget(elements, button, event) {
  const position = placeDropPosition(button, event);
  if (button.dataset.dropPosition === position) return;
  for (const place of elements.places.querySelectorAll(".place[data-drop-position]")) {
    if (place !== button) delete place.dataset.dropPosition;
  }
  button.dataset.dropPosition = position;
}

function placeDropPosition(button, event) {
  const rect = button.getBoundingClientRect();
  return event.clientY > rect.top + rect.height / 2 ? "after" : "before";
}

function clearPlaceDropTargets(elements) {
  delete elements.places.dataset.reordering;
  for (const place of elements.places.querySelectorAll(".place")) {
    place.classList.remove("window-sidebar-item-dragging");
    delete place.dataset.dropPosition;
  }
}

function isNameEditorTarget(target) {
  return !!target?.closest?.(".rename-input");
}

function isItemShortcutTarget(target, elements) {
  return !!(target && elements.content && (target === elements.content || elements.content.contains?.(target)));
}

function isDialogOpen(elements) {
  return elements.dialog && !elements.dialog.classList.contains("hidden");
}

function isMenuOpen(elements) {
  return elements.contextMenu && !elements.contextMenu.classList.contains("hidden");
}

function showKeyboardObjectMenu(elements, object, showMenuForObject) {
  const item = elements.content.querySelector(`[data-uri="${CSS.escape(object.uri)}"]`);
  const rect = item?.getBoundingClientRect();
  showMenuForObject(object, rect ? rect.left + 16 : window.innerWidth / 2, rect ? rect.top + 16 : 120);
}

function showKeyboardBackgroundMenu(elements, showBackgroundMenu) {
  const rect = elements.content.getBoundingClientRect();
  showBackgroundMenu(rect.left + Math.min(48, rect.width / 2), rect.top + Math.min(48, rect.height / 2));
}

async function openSelectedObjects(objects, openObject, showError) {
  try {
    for (const object of objects) {
      // Each replaces the one before. Who went on meanwhile does not wait.
      if (await openObject(object) === null) return;
    }
  } catch (error) {
    showError(error);
  }
}
