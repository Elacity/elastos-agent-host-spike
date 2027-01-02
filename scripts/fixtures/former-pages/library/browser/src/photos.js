import "../words.js";
import "../yes-no-sheet.js?v=yes-no-sheet-1";
import { createLargePhoto, sign } from "./photo-large.js";
import {
  between,
  countText,
  createPhotoSelection,
  isPhotoName,
  layoutOf,
  monthAt,
  monthTitle,
  photoLabel,
  placeOf,
  step,
} from "./photo-model.js";
import { createPhotoStore } from "./photo-store.js";

const HOLD = 450;
// An iPhone gives its photos as JPEG to a page that does not name HEIC. So a
// Home that cannot draw HEIC gets photos that it can draw.
const WITH_IPHONE = "image/*,.heic,.heif";
const NAMED_AT_ONCE = 40;
const ASK_SOON = 60;
const ASK_LATE = 30_000;

// The place "Photos": every photo of the Library by month. Only the tiles that
// can be seen are in the page, however many photos there are.
export function createLibraryPhotos({
  closePreview,
  elements,
  getHomeToken,
  isAttachMode,
  onAdd,
  onChoose,
  onDownload,
  onDownloadMany,
  onMenu,
  onTrash,
  onTrashed,
  setFooter,
  setStatus,
  takeFolderItems,
}) {
  const root = elements.photos;
  root.innerHTML = `
    <div class="photos-scroll">
      <div class="photos-floor" role="group" aria-label="${say("library.photos_by_month")}"></div>
      <div class="photos-empty" hidden>
        <h2>${say("library.no_photos_yet")}</h2>
        <p>${say("library.bring_in_photos_from_this_device_they_stand")}</p>
        <button type="button" class="btn btn-primary" data-photos="add">${say("library.add_photos")}</button>
      </div>
    </div>
    <p class="photos-month" aria-hidden="true"></p>
    <div class="photos-chosen" role="toolbar" aria-label="${say("library.chosen_photos")}" hidden>
      <span></span>
      <button type="button" class="btn" data-photos="download">${say("library.download")}</button>
      <button type="button" class="btn btn-danger" data-photos="trash">${say("library.move_to_trash")}</button>
      <button type="button" class="btn photos-leave" data-photos="leave" aria-label="${say("library.cancel")}"><span>${say("library.cancel")}</span>${sign("close")}</button>
    </div>
    <button type="button" class="btn btn-primary photos-add-phone" data-photos="add"><span aria-hidden="true">+</span> ${say("library.add")}</button>`;
  const part = (name) => root.querySelector(name);
  const [scroll, floor, empty] = [part(".photos-scroll"), part(".photos-floor"), part(".photos-empty")];
  const [month, chosenBar] = [part(".photos-month"), part(".photos-chosen")];

  let layout = layoutOf([], 600);
  let tiles = new Map();
  let heads = new Map();
  let open = false;
  let frame = 0;
  // The tile that the keyboard is on, and the photos that are chosen.
  let current = 0;

  const store = createPhotoStore({ getHomeToken, onChange: changed, onTrouble: trouble });
  const selection = createPhotoSelection(store);
  const { chosen } = selection;
  const large = createLargePhoto({
    store,
    onTrouble: trouble,
    onDownload: (photo) => onDownload(photo),
    onTrash: trash,
    onTurned: async (photo, index) => {
      const row = store.row(index);
      if (row?.id === photo.id) Object.assign(row, photo);
      await store.named([photo.id]);
      schedule();
    },
  });

  // One after the other. What went is gone here too when a later one is refused.
  async function trash(photos) {
    selection.reset();
    const [gone, results] = [[], []];
    try {
      for (const photo of photos) {
        results.push(await onTrash(photo));
        gone.push(photo);
      }
    } finally {
      for (const { id } of gone) chosen.delete(id);
      store.drop(gone.map((photo) => photo.id));
      if (gone.length) onTrashed(gone, results);
    }
  }

  function trouble(error) {
    if (!error || error.name === "AbortError") return;
    setStatus(error.message);
  }

  const onPhone = () => document.documentElement.dataset.elFormFactor === "phone";

  function changed({ sums, moved, gone }) {
    if (gone) leaveNoPicture();
    if (sums) {
      const { total, looked, heic } = store.sums;
      if (moved) {
        selection.reset();
        measure();
        if (!total) large.close();
        else large.moved().catch(trouble);
      }
      elements.photoInput.accept = heic ? WITH_IPHONE : "image/jpeg,image/png,image/gif,image/webp";
      empty.hidden = !(looked && !total);
      floor.hidden = !total;
    }
    schedule();
  }

  // At once, also in a page that nobody sees, where nothing is drawn.
  function leaveNoPicture() {
    closePreview();
    selection.clear();
    floor.replaceChildren();
    tiles = new Map();
    heads = new Map();
    for (const item of takeFolderItems()) {
      const icon = item.querySelector(".file-photo");
      if (!icon) continue;
      icon.classList.remove("file-photo");
      const picture = icon.querySelector("img");
      picture.src = picture.dataset.sign;
    }
  }

  // The tiles are laid out anew. What was in the middle of the screen stays there.
  function measure() {
    const room = floor.clientWidth || scroll.clientWidth;
    if (!room) return;
    const seen = between(layout, scroll.scrollTop, scroll.scrollTop + scroll.clientHeight);
    const kept = [...tiles.values()].find((tile) => tile.index >= seen.from && tile.photo);
    const old = kept && placeOf(layout, kept.index);
    layout = layoutOf(store.sums.months, room, { phone: onPhone() });
    floor.style.height = `${layout.height}px`;
    root.style.setProperty("--photo-tile", `${layout.tile}px`);
    const now = kept && scroll.scrollTop > 0 && placeOf(layout, Math.min(kept.index, layout.total - 1));
    if (old && now) scroll.scrollTop += now.top - old.top;
    current = Math.max(0, Math.min(current, layout.total - 1));
  }

  function schedule() {
    if (!open || frame) return;
    frame = window.requestAnimationFrame(() => {
      frame = 0;
      draw();
    });
  }

  function draw() {
    const [top, height] = [scroll.scrollTop, scroll.clientHeight];
    const seen = between(layout, top - height * 0.75, top + height * 1.75);
    const screen = between(layout, top, top + height);
    const next = new Map();
    for (let index = seen.from; index < seen.to; index += 1) {
      const tile = tiles.get(index) || makeTile(index);
      tiles.delete(index);
      next.set(index, tile);
      const place = placeOf(layout, index);
      tile.node.style.transform = `translate(${place.left}px, ${place.top}px)`;
      dress(tile, store.row(index));
    }
    for (const tile of tiles.values()) tile.node.remove();
    tiles = next;
    drawHeads(seen.months);
    const first = monthAt(layout, top);
    const words = first && top > first.top + 8 ? monthTitle(first.month) : "";
    month.textContent = words;
    month.hidden = !words;
    if (seen.to > seen.from) store.want(seen.from, seen.to, screen.from);
    drawChosen();
    const { total, waiting, looked, can_draw: canDraw } = store.sums;
    const work = canDraw
      ? say("library.making_small_pictures_total_of_total2", { total: (total - waiting).toLocaleString(), total2: total.toLocaleString() })
      : say("library.home_cannot_make_small_pictures_on_this");
    const count = looked ? countText(total) : "";
    setFooter(chosen.size ? say("library.count_chosen", { count: chosen.size.toLocaleString() }) : count, waiting ? work : "");
  }

  function drawHeads(months) {
    const next = new Map();
    for (const block of months) {
      const node = heads.get(block.month) || Object.assign(document.createElement("h2"), { className: "photos-head" });
      heads.delete(block.month);
      node.style.transform = `translateY(${block.top}px)`;
      const words = `${monthTitle(block.month)} ${block.count.toLocaleString()}`;
      if (node.dataset.words !== words) {
        node.dataset.words = words;
        node.innerHTML = "<span></span> <small></small>";
        node.firstElementChild.textContent = monthTitle(block.month);
        node.lastElementChild.textContent = block.count.toLocaleString();
      }
      if (!node.isConnected) floor.append(node);
      next.set(block.month, node);
    }
    for (const node of heads.values()) node.remove();
    heads = next;
  }

  function makeTile(index) {
    const node = document.createElement("button");
    node.type = "button";
    node.className = "photo-tile";
    node.dataset.index = String(index);
    node.innerHTML = '<img alt="" draggable="false" decoding="async" hidden><span class="photo-tile-words"></span>';
    floor.append(node);
    return { index, node, picture: node.firstElementChild, words: node.lastElementChild, photo: null, url: "" };
  }

  function dress(tile, photo) {
    const { node } = tile;
    node.tabIndex = tile.index === current ? 0 : -1;
    if (!photo) return;
    const url = store.pictureOf(photo);
    if (tile.url !== url) {
      tile.url = url;
      if (url) tile.picture.src = url;
      else tile.picture.removeAttribute("src");
      tile.picture.hidden = !url;
    }
    const isChosen = chosen.has(photo.id);
    const look = `${photo.id} ${photo.mark} ${photo.shown} ${isChosen}`;
    if (tile.photo && tile.look === look) return;
    [tile.photo, tile.look] = [photo, look];
    node.dataset.shown = photo.shown;
    node.setAttribute("aria-label", photoLabel(photo));
    node.setAttribute("aria-pressed", String(isChosen));
    // A tile without a picture has the name of its file.
    tile.words.innerHTML = url || photo.shown === "waiting" ? "" : elastosSheet.nameHtml(photo.name);
  }

  function drawChosen() {
    chosenBar.hidden = !chosen.size || isAttachMode();
    root.dataset.choosing = String(chosen.size > 0);
    chosenBar.firstElementChild.textContent = say("library.count_chosen", { count: chosen.size.toLocaleString() });
  }

  function leaveChoice() {
    selection.clear();
    schedule();
  }

  // The photo that a person sees on the tile, whatever the order is by now.
  const photoOn = (index) => tiles.get(index)?.photo || null;

  async function choose(index, range = false, start = -1) {
    await selection.choose(index, photoOn(index), range, start);
    schedule();
  }

  async function openLarge(photo) {
    const index = await store.placeOf(photo.id);
    if (index < 0) return setStatus(say("library.this_photo_is_not_there_any_more"));
    return large.open(source, index);
  }

  const source = {
    count: () => store.sums.total,
    photo: (index) => store.photoAt(index),
    placeOf: (id) => store.placeOf(id),
    closed(index) {
      reveal(index);
      return tiles.get(index)?.node;
    },
  };

  async function press(index, event) {
    current = index;
    if (event.shiftKey || event.metaKey || event.ctrlKey || selection.active) {
      if (!isAttachMode()) return choose(index, event.shiftKey);
    }
    const photo = photoOn(index);
    if (!photo) return undefined;
    if (isAttachMode()) {
      selection.clear();
      chosen.set(photo.id, photo);
      schedule();
      return onChoose(photo);
    }
    return openLarge(photo);
  }

  function reveal(index) {
    const place = placeOf(layout, index);
    if (!place) return;
    current = index;
    if (place.top < scroll.scrollTop + layout.head) scroll.scrollTop = place.top - layout.head;
    const under = place.top + layout.tile + layout.gap - scroll.clientHeight;
    if (under > scroll.scrollTop) scroll.scrollTop = under;
    draw();
  }

  const indexOf = (target) => {
    const tile = target.closest?.(".photo-tile");
    return tile ? Number(tile.dataset.index) : -1;
  };

  let held = 0;
  floor.addEventListener("click", (event) => {
    const index = indexOf(event.target);
    if (index < 0) return;
    // The end of a long press is no press.
    if (held === index + 1) {
      held = 0;
      return;
    }
    press(index, event).catch(trouble);
  });
  floor.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    event.stopPropagation();
    const index = indexOf(event.target);
    const photo = photoOn(index);
    if (!photo || held === index + 1) return;
    current = index;
    if (chosen.size > 1 && chosen.has(photo.id)) return;
    onMenu(photo, event.clientX, event.clientY, () => openLarge(photo)).catch(trouble);
  });
  // On a phone a long press begins to choose.
  let hold = null;
  floor.addEventListener("pointerdown", (event) => {
    held = 0;
    if (event.pointerType === "mouse" || isAttachMode()) return;
    const index = indexOf(event.target);
    if (index < 0) return;
    hold = { x: event.clientX, y: event.clientY, timer: window.setTimeout(() => {
      held = index + 1;
      choose(index);
    }, HOLD) };
  });
  const letGo = (event) => {
    const far = event.type === "pointermove" && hold && Math.hypot(event.clientX - hold.x, event.clientY - hold.y) < 10;
    if (!hold || far) return;
    window.clearTimeout(hold.timer);
    hold = null;
  };
  for (const type of ["pointermove", "pointerup", "pointercancel"]) floor.addEventListener(type, letGo);

  floor.addEventListener("focusin", (event) => {
    const index = indexOf(event.target);
    if (index >= 0 && index !== current) {
      current = index;
      schedule();
    }
  });
  floor.addEventListener("keydown", (event) => {
    const index = indexOf(event.target);
    if (index < 0) return;
    const next = step(layout, index, event.key);
    if (next !== index) {
      event.preventDefault();
      reveal(next);
      tiles.get(next)?.node.focus({ preventScroll: true });
      if (event.shiftKey && !isAttachMode()) {
        choose(next, true, index).catch(trouble);
      }
    } else if (event.key === " " && !isAttachMode()) {
      event.preventDefault();
      choose(index);
    } else if (event.key === "Delete" && !isAttachMode()) {
      event.preventDefault();
      if (!chosen.size) choose(index);
      act("trash").catch(trouble);
    } else if (event.key === "Escape" && selection.active) {
      event.stopPropagation();
      leaveChoice();
    } else if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
      event.preventDefault();
      const box = event.target.getBoundingClientRect();
      const photo = photoOn(index);
      if (photo) onMenu(photo, box.left + 16, box.top + 16, () => openLarge(photo)).catch(trouble);
    }
  });

  async function act(what) {
    if (what === "add") return onAdd();
    if (what === "leave") return leaveChoice();
    const photos = [...chosen.values()];
    if (what === "download") return onDownloadMany(photos);
    await trash(photos);
    leaveChoice();
    return undefined;
  }
  root.addEventListener("click", (event) => {
    const what = event.target.closest("[data-photos]")?.dataset.photos;
    if (what) Promise.resolve(act(what)).catch(trouble);
  });

  scroll.addEventListener("scroll", schedule, { passive: true });
  if (typeof ResizeObserver === "function") {
    new ResizeObserver(() => {
      if (!open) return;
      measure();
      schedule();
    }).observe(scroll);
  }
  document.addEventListener("visibilitychange", () => {
    if (!open) return;
    if (document.hidden) store.stop();
    else store.watch();
  });

  // -- small pictures for the files of a folder ------------------------------

  let asked = new Map();
  let asking = 0;
  let pause = ASK_SOON;
  const near = typeof IntersectionObserver === "function"
    ? new IntersectionObserver((entries) => {
      for (const { isIntersecting, target } of entries) {
        if (!isIntersecting) continue;
        near.unobserve(target);
        asked.set(target.dataset.uri, target);
      }
      if (asked.size) {
        window.clearTimeout(asking);
        asking = window.setTimeout(askNamed, ASK_SOON);
      }
    }, { rootMargin: "200px" })
    : null;

  async function askNamed() {
    const items = asked;
    asked = new Map();
    const ids = [...items.keys()];
    let waits = false;
    try {
      for (let at = 0; at < ids.length; at += NAMED_AT_ONCE) {
        const photos = await store.named(ids.slice(at, at + NAMED_AT_ONCE));
        for (const photo of photos) {
          const url = store.pictureOf(photo);
          const item = items.get(photo.id);
          const icon = item?.querySelector(".file-icon");
          if (url && icon) {
            icon.classList.add("file-photo");
            const picture = icon.querySelector("img");
            picture.dataset.sign ||= picture.getAttribute("src");
            picture.src = url;
          } else if (photo.shown === "waiting" && item?.isConnected) {
            // Home makes this one now. It is asked for again, ever more slowly.
            waits = true;
            asked.set(photo.id, item);
          }
        }
      }
    } catch {
      // The sign of the file stays. It opens as before.
    }
    pause = waits ? Math.min(2 * pause, ASK_LATE) : ASK_SOON;
    if (!asked.size) return;
    window.clearTimeout(asking);
    asking = window.setTimeout(askNamed, pause);
  }

  return {
    // A file of a folder shows its photo in place of a sign.
    watchItem(item, object) {
      if (near && object.kind === "file" && !object.blocked_reason && isPhotoName(object.name)) near.observe(item);
    },
    // A photo opened in its folder: large, with the other photos of the folder
    // beside it. `false` when Home knows no photo there.
    async openFile(object, objects, inTrash) {
      const files = objects.filter((one) => one.kind === "file" && !one.blocked_reason && isPhotoName(one.name));
      const rows = new Map();
      const photo = async (index) => {
        const uri = files[index]?.uri;
        if (uri && !rows.has(uri)) rows.set(uri, (await store.named([uri]))[0] || null);
        return rows.get(uri) || null;
      };
      const at = files.findIndex((one) => one.uri === object.uri);
      if (at < 0 || !(await photo(at).catch(() => null))) return false;
      large.open({
        inTrash,
        photo,
        count: () => files.length,
        removed: (gone) => files.splice(files.findIndex((one) => one.uri === gone.id), 1),
        turned: (turned) => rows.set(turned.id, turned),
      }, at).catch(trouble);
      return true;
    },
    show() {
      if (open) return;
      open = true;
      root.classList.remove("hidden");
      measure();
      if (!document.hidden) store.watch();
      schedule();
    },
    hide() {
      if (!open) return;
      open = false;
      large.close();
      selection.clear();
      store.stop();
      root.classList.add("hidden");
    },
    get isOpen() { return open; },
    empty: store.empty,
    store,
  };
}
