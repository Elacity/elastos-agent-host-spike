// Where every photo stands on the screen, worked out from how many there are in
// each month. Nothing here touches the page, so a Library with 20,000 photos is
// laid out before the first of them is there.

import "../words.js";
export const PHOTOS_URI = "photos://all";

export function createPhotoSelection(store) {
  const chosen = new Map();
  let anchor = -1;
  let pending = null;

  function reset() {
    pending = null;
    anchor = -1;
  }

  function clear() {
    reset();
    chosen.clear();
  }

  async function choose(index, photo, range = false, start = -1) {
    pending = null;
    if (!photo) return;
    const from = anchor < 0 ? start : anchor;
    if (range && from >= 0) {
      const { at } = store.sums;
      const photos = [];
      pending = photos;
      try {
        for (let nth = Math.min(from, index); nth <= Math.max(from, index); nth += 1) {
          const one = await store.photoAt(nth);
          if (pending !== photos || at !== store.sums.at || !one) return;
          photos.push(one);
        }
        for (const one of photos) chosen.set(one.id, one);
      } finally {
        if (pending === photos) pending = null;
      }
    } else if (!chosen.delete(photo.id)) {
      chosen.set(photo.id, photo);
    }
    anchor = index;
  }

  return { chosen, choose, clear, reset, get active() { return !!(chosen.size || pending); } };
}

export function isPhotosUri(uri) {
  return uri === PHOTOS_URI;
}

const PHOTO_NAME = /\.(jpe?g|jpe|jfif|png|gif|webp|hei[cf])$/i;

export function isPhotoName(name) {
  return PHOTO_NAME.test(String(name || ""));
}

// Tiles as wide as about 150 points, and three beside each other on a phone.
export function columnsFor(width, phone) {
  if (phone) return width >= 600 ? 5 : 3;
  return Math.max(3, Math.round(width / 156));
}

export function layoutOf(months, width, { phone = false } = {}) {
  const gap = phone ? 3 : 5;
  const head = phone ? 42 : 46;
  const columns = columnsFor(width, phone);
  const tile = Math.max(40, Math.floor((width - gap * (columns - 1)) / columns));
  const blocks = [];
  let top = 0;
  let from = 0;
  for (const [month, count] of months) {
    const rows = Math.ceil(count / columns);
    blocks.push({ month, count, from, top, first: top + head });
    top += head + rows * (tile + gap) + (phone ? 6 : 12);
    from += count;
  }
  return { blocks, columns, tile, gap, head, height: top, total: from };
}

// The last block whose `key` is not past `value`.
function blockAt(blocks, key, value) {
  let low = 0;
  let high = blocks.length - 1;
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (blocks[middle][key] <= value) low = middle;
    else high = middle - 1;
  }
  return low;
}

export function monthAt(layout, top) {
  return layout.blocks[blockAt(layout.blocks, "top", top)] || null;
}

export function placeOf(layout, index) {
  const block = layout.blocks[blockAt(layout.blocks, "from", index)];
  if (!block || index < 0 || index >= layout.total) return null;
  const nth = index - block.from;
  const step = layout.tile + layout.gap;
  return {
    left: (nth % layout.columns) * step,
    top: block.first + Math.floor(nth / layout.columns) * step,
  };
}

// The months and the photos between two heights.
export function between(layout, top, bottom) {
  const step = layout.tile + layout.gap;
  const months = [];
  let from = layout.total;
  let to = 0;
  for (let nth = blockAt(layout.blocks, "top", top); nth < layout.blocks.length; nth += 1) {
    const block = layout.blocks[nth];
    if (block.top >= bottom) break;
    months.push(block);
    const first = Math.max(0, Math.floor((top - block.first) / step));
    const last = Math.ceil((bottom - block.first) / step);
    const start = block.from + Math.min(block.count, first * layout.columns);
    const end = block.from + Math.max(0, Math.min(block.count, last * layout.columns));
    if (start >= end) continue;
    from = Math.min(from, start);
    to = Math.max(to, end);
  }
  return { months, from: Math.min(from, to), to };
}

// Where an arrow key leads. Down from the last row of a month goes to the same
// column of the next one.
export function step(layout, index, key) {
  const last = layout.total - 1;
  if (key === "Home") return 0;
  if (key === "End") return last;
  if (key === "ArrowLeft") return Math.max(0, index - 1);
  if (key === "ArrowRight") return Math.min(last, index + 1);
  if (key === "PageUp" || key === "PageDown") {
    let at = index;
    for (let row = 0; row < 4; row += 1) at = step(layout, at, key === "PageUp" ? "ArrowUp" : "ArrowDown");
    return at;
  }
  if (key !== "ArrowUp" && key !== "ArrowDown") return index;
  const nth = blockAt(layout.blocks, "from", index);
  const block = layout.blocks[nth];
  const inside = index - block.from;
  const column = inside % layout.columns;
  if (key === "ArrowDown") {
    if (inside + layout.columns < block.count) return index + layout.columns;
    // The last row may be shorter than the one above it.
    const lastRow = Math.floor((block.count - 1) / layout.columns);
    if (Math.floor(inside / layout.columns) < lastRow) return block.from + block.count - 1;
    const next = layout.blocks[nth + 1];
    return next ? next.from + Math.min(column, next.count - 1) : index;
  }
  if (inside >= layout.columns) return index - layout.columns;
  const before = layout.blocks[nth - 1];
  if (!before) return index;
  const lastRow = Math.floor((before.count - 1) / layout.columns) * layout.columns;
  return before.from + Math.min(lastRow + column, before.count - 1);
}

// Times come from the clock on the wall where the photo was taken, counted as if
// that clock had shown the time of Greenwich. So they are written in that zone.
export function monthTitle(month, now = new Date(), locale = undefined) {
  const [year, number] = String(month).split("-").map(Number);
  const names = { month: "long", timeZone: "UTC" };
  if (year !== now.getFullYear()) names.year = "numeric";
  return new Intl.DateTimeFormat(locale, names).format(new Date(Date.UTC(year, number - 1, 15)));
}

export function photoTime(photo, locale = undefined, short = false) {
  const names = { day: "numeric", month: short ? "short" : "long", year: "numeric", timeZone: "UTC" };
  if (photo.sure) Object.assign(names, { hour: "2-digit", minute: "2-digit" });
  return new Intl.DateTimeFormat(locale, names).format(new Date(Number(photo.at || 0) * 1000));
}

const SHOWN = {
  waiting: say("library.its_picture_is_on_its_way"),
  damaged: say("library.home_cannot_draw_it"),
  "other-kind": say("library.home_cannot_draw_it"),
  "too-large": say("library.too_large_for_a_small_picture"),
};

// What a screen reader says for one tile.
export function photoLabel(photo, locale = undefined) {
  const more = SHOWN[photo.shown] ? `, ${SHOWN[photo.shown]}` : "";
  return `${photo.name}, ${photoTime(photo, locale)}${more}`;
}

// What a person reads under a photo that is not whole; empty when it is.
export function photoTrouble(photo, drawn) {
  if (photo.shown === "part") {
    return say("library.a_part_of_this_photo_is_missing_the_file_ends");
  }
  if (drawn) return "";
  if (photo.shown === "damaged") {
    return say("library.home_cannot_draw_this_photo_the_file_is");
  }
  if (photo.media_type === "image/heic") {
    return say("library.this_is_an_iphone_photo_heic_this_computer");
  }
  return say("library.home_cannot_draw_this_file_it_is_still_here");
}

// Many photos in one answer: four bytes with the length of the object, the
// object, and the small pictures one behind the other.
export function unbundle(buffer) {
  const length = new DataView(buffer).getUint32(0);
  const part = JSON.parse(new TextDecoder().decode(new Uint8Array(buffer, 4, length)));
  let at = 4 + length;
  for (const photo of part.photos) {
    const bytes = Number(photo.bytes) || 0;
    photo.picture = bytes ? new Blob([new Uint8Array(buffer, at, bytes)], { type: "image/jpeg" }) : null;
    at += bytes;
  }
  if (at !== buffer.byteLength) throw new Error(say.english("library.the_photos_came_incomplete"));
  return part;
}

export function countText(count) {
  return say("library.count2_photos", { count, count2: Number(count).toLocaleString() });
}
