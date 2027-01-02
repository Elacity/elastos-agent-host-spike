import "../words.js";
import {
  baseName,
  canPublishObject,
  dayWord,
  escapeHtml,
  formatBytes,
  formatTime,
  iconFor,
  inTrash,
  isTrashRootUri,
  isTrashUri,
  isWebSpaceUri,
  isBlockedObject,
  isDirectory,
  isLink,
  isProtectedContent,
  kindWord,
  sharedWith,
  visibilityContract,
} from "./model.js?v=home-sixth-1";
import { markItemSelected } from "./selection.js";
import { ROW_WINDOW_THRESHOLD, createRowWindow } from "./row-window.js";

const LARGE_RENDER_THRESHOLD = 240;
const INITIAL_RENDER_LIMIT = 120;
const RENDER_CHUNK_SIZE = 180;
const OBJECT_NODE_CACHE_LIMIT = 3_000;

export function iconPlaceholder(src, className) {
  const safeSrc = escapeHtml(src);
  return `<span class="${className}" aria-hidden="true"><img src="${safeSrc}" alt="" loading="eager" decoding="async"></span>`;
}

export function createLibraryRenderer({
  choosing,
  currentFolderReadOnly,
  elements,
  isSelected,
  onItem = () => {},
  perf,
  releaseHiddenTargets,
  selectedObjects,
  state,
  visibleObjects,
}) {
  const rowWindow = createRowWindow({ content: elements.content, renderHeader: renderListHeader, renderObject });
  let place = "";

  function renderContent() {
    const startedAt = performance.now();
    const job = ++state.contentRenderJob;
    const before = place;
    place = [state.currentUri, state.query, state.sort, state.sortOrder, state.showHidden].join("\u0000");
    elements.content.dataset.view = state.view === "list" ? "list" : "grid";
    elements.sortSelect.value = state.sort;
    const objects = visibleObjects();
    releaseHiddenTargets();
    if (objects.length > ROW_WINDOW_THRESHOLD) {
      elements.content.dataset.empty = "false";
      elements.content.setAttribute("role", "listbox");
      // A change in the folder that is open leaves the person where they are.
      const built = rowWindow.show(objects, before === place ? elements.content.scrollTop : 0);
      pruneObjectNodeCache(rowWindow.built());
      perf.contentRenderCount += 1;
      perf.lastContentRender = {
        durationMs: performance.now() - startedAt,
        objectCount: objects.length,
        renderedCount: built,
        complete: true,
        windowed: true,
        view: state.view,
      };
      return;
    }
    rowWindow.stop();
    if (!objects.length) {
      elements.content.dataset.empty = "true";
      elements.content.removeAttribute("role");
      elements.content.replaceChildren(renderEmpty(emptyStateCopy(state)));
      perf.contentRenderCount += 1;
      perf.lastContentRender = {
        durationMs: performance.now() - startedAt,
        objectCount: 0,
        view: state.view,
      };
      return;
    }
    elements.content.dataset.empty = "false";
    elements.content.setAttribute("role", "listbox");
    const chunked = objects.length > LARGE_RENDER_THRESHOLD;
    const firstLimit = chunked ? Math.min(INITIAL_RENDER_LIMIT, objects.length) : objects.length;
    const fragment = document.createDocumentFragment();
    if (state.view === "list") {
      fragment.appendChild(renderListHeader());
    }
    for (const object of objects.slice(0, firstLimit)) {
      fragment.appendChild(renderObject(object));
    }
    elements.content.replaceChildren(fragment);
    pruneObjectNodeCache(objects);
    perf.contentRenderCount += 1;
    perf.lastContentRender = {
      durationMs: performance.now() - startedAt,
      objectCount: objects.length,
      initialRenderedCount: firstLimit,
      renderedCount: firstLimit,
      complete: !chunked,
      chunked,
      view: state.view,
    };
    if (chunked) {
      renderContentChunks(objects, firstLimit, job, startedAt);
    }
  }

  function emptyStateCopy(state) {
    if (state.listedUri !== state.currentUri) {
      return state.loading
        ? { title: say("library.opening_this_folder"), body: "" }
        : { title: say("library.this_folder_could_not_be_opened"), body: say("library.press_refresh_to_try_again") };
    }
    if (state.query) {
      if (state.found?.looking || state.found?.reading) {
        return { title: say("library.looking_in_all_places"), body: say("library.by_name_and_in_your_text_files") };
      }
      if (state.found?.failed) {
        return { title: say("library.no_matching_items_here"), body: say("library.library_could_not_look_in_the_other_places") };
      }
      return { title: say("library.no_matching_items"), body: say("library.try_another_search") };
    }
    if (isWebSpaceUri(state.currentUri)) {
      return {
        title: say("library.this_space_is_empty"),
        body: say("library.everybody_on_this_home_sees_what_is_in_a"),
        canAdd: !currentFolderReadOnly(),
      };
    }
    if (isTrashRootUri(state.currentUri)) return { title: say("library.trash_is_empty"), body: "" };
    if (isTrashUri(state.currentUri)) return { title: say("library.this_folder_is_empty"), body: "" };
    return {
      title: say("library.bring_in_your_photos_and_files"),
      body: say("library.drag_them_into_this_window_or_choose_them"),
      phoneBody: say("library.pick_them_on_this_phone"),
      kept: say("library.they_stay_in_your_home"),
      canAdd: !currentFolderReadOnly(),
    };
  }

  // A folder that can take files starts with the button for it.
  function renderEmpty(copy) {
    const empty = document.createElement("div");
    empty.className = "empty";
    const line = (text, className = "") => text
      ? `<span${className ? ` class="${className}"` : ""}>${escapeHtml(text)}</span>` : "";
    empty.innerHTML = `
      <div class="empty-inner">
        ${copy.kept ? `<div class="empty-pictures" aria-hidden="true">${["file-image", "file-pdf", "file-video"]
          .map((name) => `<img src="icons/${name}.svg" alt="">`).join("")}</div>` : ""}
        <h2>${escapeHtml(copy.title)}</h2>
        ${copy.body ? `<p>${line(copy.body, copy.phoneBody ? "not-on-phone" : "")}${line(copy.phoneBody, "on-phone")}${line(copy.kept)}</p>` : ""}
        ${copy.canAdd ? `<button class="btn btn-primary btn-large" type="button" data-empty-action="add"><span class="plus" aria-hidden="true"></span>${say("library.add_photos_and_files")}</button>
        <button class="btn btn-quiet" type="button" data-empty-action="folder">${say("library.new_folder")}</button>` : ""}
      </div>`;
    return empty;
  }

  function renderContentChunks(objects, startIndex, job, startedAt) {
    window.requestAnimationFrame(() => {
      if (job !== state.contentRenderJob) return;
      const fragment = document.createDocumentFragment();
      const nextIndex = Math.min(startIndex + RENDER_CHUNK_SIZE, objects.length);
      for (const object of objects.slice(startIndex, nextIndex)) {
        fragment.appendChild(renderObject(object));
      }
      elements.content.appendChild(fragment);
      if (nextIndex < objects.length) {
        renderContentChunks(objects, nextIndex, job, startedAt);
        return;
      }
      perf.lastContentRender = {
        ...(perf.lastContentRender || {}),
        durationMs: perf.lastContentRender?.durationMs || 0,
        completeDurationMs: performance.now() - startedAt,
        renderedCount: objects.length,
        complete: true,
      };
    });
  }

  function renderListHeader() {
    const header = document.createElement("div");
    header.className = "explore-table-headers";
    header.setAttribute("aria-hidden", "true");
    header.innerHTML = `
      <span class="explore-table-headers-th explore-table-headers-th--name">${say("library.name")}</span>
      <span class="explore-table-headers-th explore-table-headers-th--modified">${say("library.modified")}</span>
      <span class="explore-table-headers-th explore-table-headers-th--size">${say("library.size")}</span>
      <span class="explore-table-headers-th explore-table-headers-th--type">${say("library.type")}</span>
      <span class="explore-table-headers-th" aria-hidden="true"></span>
    `;
    return header;
  }

  function renderObject(object) {
    const signature = objectRenderSignature(object);
    const cached = state.objectNodeCache.get(object.uri);
    if (cached && cached.signature === signature && !cached.node.querySelector(".rename-input")) {
      perf.objectNodeCacheHits += 1;
      markItemSelected(cached.node, isSelected(object.uri));
      state.objectNodeCache.delete(object.uri);
      state.objectNodeCache.set(object.uri, cached);
      return cached.node;
    }
    perf.objectNodeCacheMisses += 1;
    const item = document.createElement("article");
    item.className = "item";
    item.dataset.uri = object.uri;
    item.dataset.kind = object.kind;
    item.dataset.blocked = isBlockedObject(object) ? "true" : "false";
    item.setAttribute("role", "option");
    markItemSelected(item, isSelected(object.uri));
    item.draggable = !isBlockedObject(object);
    item.tabIndex = 0;
    const visibility = visibilityContract(object);
    const inPublicFolder = visibility.placement === "public_folder";
    const place = placeText(object);
    const people = sharedWith(object);
    const badges = [
      isBlockedObject(object) ? `<span class="badge badge-blocked">${say("library.blocked")}</span>` : "",
      inPublicFolder && !object.published ? `<span class="badge badge-public-folder">${say("library.public_folder")}</span>` : "",
      object.published ? `<span class="badge badge-published">${isProtectedContent(object) ? say("library.published") : say("library.shared")}</span>` : "",
      object.published_document ? `<span class="badge badge-published">${say("library.published")}</span>` : "",
      people.length ? `<span class="badge badge-person"><bdi>${escapeHtml(people[0])}</bdi>${people.length > 1 ? ` ${say("library.and_count_more", { count: people.length - 1 })}` : ""}</span>` : "",
      inTrash(object) ? `<span class="badge badge-trash">${say("library.trash")}</span>` : "",
      place ? `<span class="badge badge-place">${escapeHtml(place)}</span>` : "",
    ].join("");
    const badgesMarkup = badges ? `<span class="badges">${badges}</span>` : "";
    const kind = kindWord(object);
    const day = dayWord(object.modified_at);
    const size = isDirectory(object) || isLink(object) ? "" : formatBytes(object.size);
    item.innerHTML = `
      ${iconPlaceholder(iconFor(object), "file-icon")}
      <span class="item-name" data-name-uri="${escapeHtml(object.uri)}" title="${escapeHtml(object.name)}">${escapeHtml(object.name)}</span>
      <span class="item-date" title="${escapeHtml(formatTime(object.modified_at))}">${escapeHtml(day)}</span>
      <span class="item-size">${escapeHtml(size || "-")}</span>
      <span class="item-type">${escapeHtml(kind)}</span>
      <span class="item-facts">${escapeHtml([day, kind, size].filter((fact) => fact && fact !== "-").join(" · "))}</span>
      ${badgesMarkup}
      ${itemActionsMarkup(object)}
    `;
    state.objectNodeCache.set(object.uri, { signature, node: item });
    onItem(item, object);
    return item;
  }

  // What can be done with a file stands on the file. Open and Share show on
  // the chosen one, the three dots hold everything else.
  function itemActionsMarkup(object) {
    const name = escapeHtml(object.name);
    const button = (action, label) =>
      `<button class="btn item-action" type="button" data-item-action="${action}" aria-label="${label} ${name}">${label}</button>`;
    const usable = !choosing() && !isBlockedObject(object) && !isLink(object) && !inTrash(object);
    return `<span class="item-actions">
      ${usable ? button("open", say("library.open")) : ""}
      ${usable && canPublishObject(object) ? button("share", say("library.share")) : ""}
      <button class="item-more" type="button" data-item-action="menu" title="${say("library.more")}" aria-label="${say("library.more_for_name", { name })}" aria-haspopup="true"><span class="dots" aria-hidden="true"></span></button>
    </span>`;
  }

  // Where something lies that Search found outside the open folder.
  function placeText(object) {
    if (!state.query || state.objectsByUri.has(object.uri)) return "";
    const from = object.uri.slice(0, object.uri.lastIndexOf("/"));
    const root = state.roots.find((place) => place.uri === from);
    return say("library.in_in", { in: object.found?.in || root?.label || baseName(from) });
  }

  function objectRenderSignature(object) {
    return [
      placeText(object),
      object.uri,
      object.kind,
      object.name,
      object.mime || "",
      object.size || 0,
      object.modified_at || 0,
      dayWord(object.modified_at),
      object.revision || "",
      object.content_cid || "",
      object.published_cid || "",
      object.published_document || "",
      object.availability || "",
      object.metadata?.visibility?.placement || "",
      object.metadata?.visibility?.effective_access || "",
      object.published ? 1 : 0,
      object.shared ? 1 : 0,
      sharedWith(object).join("\u0001"),
      object.blocked_reason || "",
      inTrash(object) ? 1 : 0,
      isBlockedObject(object) ? 1 : 0,
      Array.isArray(object.capabilities) ? object.capabilities.join() : "",
    ].join("\u0000");
  }

  function pruneObjectNodeCache(visible) {
    if (state.objectNodeCache.size <= OBJECT_NODE_CACHE_LIMIT) return;
    const visibleUris = new Set(visible.map((object) => object.uri));
    for (const uri of state.objectNodeCache.keys()) {
      if (state.objectNodeCache.size <= OBJECT_NODE_CACHE_LIMIT) break;
      if (!visibleUris.has(uri)) state.objectNodeCache.delete(uri);
    }
  }

  function renderFooter() {
    const visible = visibleObjects().length;
    const selected = selectedObjects().length;
    const prefix = selected ? `${say("library.selected_selected", { selected })} ` : "";
    const currentCrumb = elements.breadcrumbs.querySelector(".crumb-current");
    elements.content.dataset.chosen = selected === 1 ? "one" : selected ? "many" : "none";
    elements.footerLeft.textContent = say("library.prefix_visible_items", { visible, prefix });
    elements.footerRight.textContent = currentCrumb?.textContent || say("library.library");
  }

  function scheduleContentRender() {
    if (state.contentRenderFrame) return;
    state.contentRenderFrame = window.requestAnimationFrame(() => {
      state.contentRenderFrame = 0;
      renderContent();
      renderFooter();
    });
  }

  function syncViewButtons() {
    elements.gridButton.classList.toggle("layout-toggle-segment-active", state.view !== "list");
    elements.listButton.classList.toggle("layout-toggle-segment-active", state.view === "list");
    elements.gridButton.setAttribute("aria-pressed", state.view !== "list" ? "true" : "false");
    elements.listButton.setAttribute("aria-pressed", state.view === "list" ? "true" : "false");
  }

  /** Makes sure that an item has a row, and brings the row to the screen in a very large folder. */
  function revealObject(uri) {
    const objects = visibleObjects();
    const index = objects.findIndex((object) => object.uri === uri);
    if (rowWindow.active()) {
      rowWindow.reveal(index);
      return;
    }
    // The rows of a large folder are built bit by bit. This one is needed now.
    const built = elements.content.querySelectorAll(".item").length;
    if (index < built) return;
    state.contentRenderJob += 1;
    elements.content.append(...objects.slice(built).map(renderObject));
  }

  function syncContentViewMode() {
    const first = rowWindow.active() ? visibleObjects()[rowWindow.firstOnScreen()] : null;
    elements.content.dataset.view = state.view === "list" ? "list" : "grid";
    if (first) {
      rowWindow.show(visibleObjects());
      rowWindow.reveal(visibleObjects().indexOf(first));
      return;
    }
    elements.content.querySelector(".explore-table-headers")?.remove();
    if (state.view === "list" && visibleObjects().length) {
      elements.content.prepend(renderListHeader());
    }
  }

  return {
    renderContent,
    renderFooter,
    revealObject,
    scheduleContentRender,
    syncContentViewMode,
    syncViewButtons,
  };
}
