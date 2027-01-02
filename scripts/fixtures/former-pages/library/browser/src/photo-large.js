import "../words.js";
import "../yes-no-sheet.js?v=yes-no-sheet-1";
import { photoLabel, photoTime, photoTrouble } from "./photo-model.js";

// How far a finger goes before it means the next photo.
const SWIPE = 56;
const ZOOM = 2.5;

const SIGNS = {
  close: "M6 6l12 12M18 6 6 18",
  left: "M15 5l-7 7 7 7",
  right: "M9 5l7 7-7 7",
  turn: "M20 11a8 8 0 1 0-2.6 6.4M20 5v6h-6",
  download: "M12 4v11M7.500 11 12 15.500 16.500 11M5 20h14",
  trash: "M4 7h16M9 7V4.500h6V7M6.500 7l1 13h9l1-13M10 11v5.500M14 11v5.500",
};

export function sign(name) {
  return `<svg class="photo-sign" viewBox="0 0 24 24" aria-hidden="true"><path d="${SIGNS[name]}"/></svg>`;
}

function button(name, label, extra = "") {
  return `<button type="button" class="photo-large-button ${extra}" data-do="${name}" aria-label="${label}" title="${label}">${sign(name)}</button>`;
}

// One photo in the whole window. `source` says how many there are and gives one
// by its place; the small picture of it is there at once.
export function createLargePhoto({ onDownload, onTrash, onTrouble, onTurned, store }) {
  const dialog = document.createElement("dialog");
  dialog.className = "photo-large";
  dialog.tabIndex = -1;
  dialog.innerHTML = `
    <header class="photo-large-bar">
      <div class="photo-large-words"><strong></strong><span></span></div>
      ${button("turn", say("library.turn_right"))}
      ${button("download", say("library.download"))}
      ${button("trash", say("library.move_to_trash"))}
      ${button("close", say("library.close"), "photo-large-close")}
    </header>
    <div class="photo-large-stage">
      <img class="photo-large-picture" alt="" draggable="false">
      <p class="photo-large-trouble" role="status"></p>
    </div>
    ${button("left", say("library.photo_before"), "photo-large-side photo-large-left")}
    ${button("right", say("library.next_photo"), "photo-large-side photo-large-right")}
    <p class="photo-large-place" aria-live="polite"></p>`;
  document.body.append(dialog);
  const part = (name) => dialog.querySelector(name);
  const [title, name] = [part("strong"), part(".photo-large-words span")];
  const [stage, picture] = [part(".photo-large-stage"), part("img")];
  const [trouble, place] = [part(".photo-large-trouble"), part(".photo-large-place")];
  const button_ = (what) => part(`[data-do="${what}"]`);

  let source = null;
  let index = -1;
  let photo = null;
  // Counts what is asked for, and names what `photo` came from.
  let showing = 0;
  let shown = 0;
  // The photo in the window and the two beside it.
  const whole = new Map();
  let before = null;
  let turning = false;

  function fetchWhole(one) {
    const key = `${one.id} ${one.mark}`;
    if (!whole.has(key)) {
      const controller = new AbortController();
      const entry = { controller, url: "", id: one.id };
      entry.ready = store.large(one.id, controller.signal).then((blob) => {
        entry.url = URL.createObjectURL(blob);
        return entry.url;
      });
      entry.ready.catch(() => { whole.delete(key); });
      whole.set(key, entry);
    }
    return whole.get(key);
  }

  function keepOnly(photos) {
    const kept = new Set(photos.filter(Boolean).map((one) => `${one.id} ${one.mark}`));
    for (const [key, entry] of whole) {
      if (kept.has(key)) continue;
      entry.controller.abort();
      if (entry.url) URL.revokeObjectURL(entry.url);
      whole.delete(key);
    }
  }

  // The picture is there only when the browser has unpacked it: no flicker.
  async function drawn(url) {
    const next = new Image();
    next.src = url;
    await next.decode();
    return next;
  }

  // A button that is off or away would keep the keyboard for itself.
  function off(what, how, now) {
    const one = button_(what);
    if (now && document.activeElement === one) dialog.focus();
    one[how] = now;
  }

  function put(url, small) {
    picture.src = url;
    picture.hidden = false;
    picture.classList.toggle("photo-large-small", small);
  }

  async function show(to) {
    const mine = (showing += 1);
    const was = index;
    index = Math.max(0, Math.min(to, source.count() - 1));
    const one = await source.photo(index).catch(onTrouble);
    if (mine !== showing || !dialog.open) return;
    if (!one) {
      if (photo) index = was;
      else close();
      return;
    }
    photo = one;
    shown = mine;
    leaveZoom();
    title.textContent = photoTime(one, undefined, document.documentElement.dataset.elFormFactor === "phone");
    // A name comes from outside: it keeps to its own place and shows its signs.
    name.innerHTML = elastosSheet.nameHtml(one.name);
    picture.alt = photoLabel(one);
    dialog.setAttribute("aria-label", photoLabel(one));
    sayPlace();
    off("turn", "hidden", !one.can_turn);
    off("trash", "hidden", Boolean(source.inTrash));
    trouble.textContent = "";
    const small = store.pictureOf(one);
    if (small) put(small, true);
    else picture.hidden = true;
    if (one.width && one.height) {
      picture.style.setProperty("--photo-shape", `${one.width} / ${one.height}`);
      picture.style.setProperty("--photo-wide", one.width / one.height);
    }
    stage.dataset.busy = "true";
    let good = false;
    try {
      const url = await fetchWhole(one).ready;
      await drawn(url);
      if (mine !== showing) return;
      put(url, false);
      good = true;
    } catch (error) {
      if (mine !== showing || error?.name === "AbortError") return;
      if (error?.status) onTrouble(error);
      if (!small) picture.hidden = true;
    }
    delete stage.dataset.busy;
    trouble.textContent = photoTrouble(one, good || Boolean(small));
    const beside = await Promise.all([source.photo(index + 1), source.photo(index - 1)].map((two) => two.catch(() => null)));
    if (mine !== showing) return;
    keepOnly([one, ...beside]);
    beside.filter(Boolean).forEach(fetchWhole);
  }

  function sayPlace() {
    const count = source.count();
    place.textContent = say("library.index_of_count", { index: (index + 1).toLocaleString(), count: count.toLocaleString() });
    off("left", "disabled", index === 0);
    off("right", "disabled", index >= count - 1);
  }

  // The photos stand in a new order. The one that is open stays open, at its new
  // place; one that went away leaves its place to the next.
  async function moved() {
    const one = photo;
    // A photo that is on its way is looked for in the new order anyhow.
    if (!one || shown !== showing || !source.placeOf) return;
    const at = await source.placeOf(one.id);
    if (photo !== one || shown !== showing) return;
    if (at < 0) {
      photo = null;
      await show(index);
      return;
    }
    index = at;
    sayPlace();
  }

  function open(from, at) {
    source = from;
    before = document.activeElement;
    if (!dialog.open) dialog.showModal();
    dialog.focus();
    return show(at);
  }

  function close() {
    if (dialog.open) dialog.close();
  }

  dialog.addEventListener("close", () => {
    showing += 1;
    keepOnly([]);
    picture.removeAttribute("src");
    const back = source?.closed?.(index) || before;
    photo = null;
    source = null;
    back?.focus?.({ preventScroll: true });
  });

  function go(by) {
    if (source && index + by >= 0 && index + by < source.count()) show(index + by);
  }

  async function act(what) {
    if (what === "close") return close();
    if (what === "left") return go(-1);
    if (what === "right") return go(1);
    const one = photo;
    if (!one) return undefined;
    if (what === "download") return onDownload(one);
    if (what === "turn") {
      if (turning) return undefined;
      turning = true;
      try {
        const turned = await store.turn(one.id);
        source?.turned?.(turned);
        await onTurned(turned, index);
        if (photo === one) await show(index);
      } finally {
        turning = false;
      }
      return undefined;
    }
    // The photo after it takes its place.
    await onTrash([one]);
    if (photo === one) photo = null;
    source?.removed?.(one);
    return source?.count() ? show(index) : close();
  }

  dialog.addEventListener("click", (event) => {
    const what = event.target.closest("[data-do]")?.dataset.do;
    if (what) Promise.resolve(act(what)).catch(onTrouble);
  });

  dialog.addEventListener("keydown", (event) => {
    const what = { ArrowLeft: "left", ArrowRight: "right", Delete: "trash", r: "turn", R: "turn" }[event.key];
    // Escape closes the dialog by itself. Home's own keys stay Home's.
    if (!what || event.metaKey || event.ctrlKey || event.altKey) {
      event.stopPropagation();
      return;
    }
    if (what === "turn" && button_("turn").hidden) return;
    if (what === "trash" && button_("trash").hidden) return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat || what === "left" || what === "right") Promise.resolve(act(what)).catch(onTrouble);
  });

  // A finger goes to the photo beside it; two taps bring this one closer.
  let finger = null;
  stage.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 || stage.dataset.zoom) return;
    finger = { id: event.pointerId, x: event.clientX, y: event.clientY };
  });
  stage.addEventListener("pointermove", (event) => {
    if (event.pointerId !== finger?.id || event.pointerType === "mouse") return;
    picture.style.translate = `${event.clientX - finger.x}px 0`;
  });
  const lift = (event) => {
    if (event.pointerId !== finger?.id) return;
    const [x, y] = [event.clientX - finger.x, event.clientY - finger.y];
    finger = null;
    picture.style.translate = "";
    if (event.type === "pointerup" && Math.abs(x) > SWIPE && Math.abs(x) > 1.5 * Math.abs(y)) go(x < 0 ? 1 : -1);
  };
  stage.addEventListener("pointerup", lift);
  stage.addEventListener("pointercancel", lift);

  function leaveZoom() {
    delete stage.dataset.zoom;
    picture.style.width = "";
    picture.style.height = "";
  }

  stage.addEventListener("dblclick", (event) => {
    if (stage.dataset.zoom) return leaveZoom();
    const old = picture.getBoundingClientRect();
    if (picture.hidden || !old.width) return undefined;
    const [x, y] = [(event.clientX - old.left) / old.width, (event.clientY - old.top) / old.height];
    stage.dataset.zoom = "true";
    picture.style.width = `${old.width * ZOOM}px`;
    picture.style.height = `${old.height * ZOOM}px`;
    const room = stage.getBoundingClientRect();
    stage.scrollTo(x * old.width * ZOOM - (event.clientX - room.left), y * old.height * ZOOM - (event.clientY - room.top));
    return undefined;
  });

  return {
    close,
    moved,
    open,
    get isOpen() { return dialog.open; },
    get index() { return index; },
  };
}
