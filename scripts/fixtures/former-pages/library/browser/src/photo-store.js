import "../words.js";
import { unbundle } from "./photo-model.js";

const PART = 60;
// Pictures of about ten screens stay; older ones are fetched again when needed.
const MOST_PICTURES = 900;
const AT_ONCE = 3;
const AGAIN_AFTER = 5_000;

const NOTHING = { at: 0, made: 0, total: 0, waiting: 0, looked: false, months: [], can_draw: true };
const URL_OF_PHOTOS = "/api/apps/library/photos";

// Home is locked (423), or this sign-in is over: nothing of it stays in a page.
export const isShut = (status) => [401, 403, 423].includes(status);

// What Home knows about the photos, as far as the page has seen it. It asks for
// the parts that are on the screen, the newest wish first, and waits for news.
export function createPhotoStore({ getHomeToken, onChange, onTrouble, fetchPhotos = (...args) => fetch(...args) }) {
  let sums = { ...NOTHING };
  let rows = new Map();
  // By photo: the address of its small picture, and which content it shows.
  const pictures = new Map();
  const parts = new Map();
  let wanted = [];
  let running = 0;
  let watching = null;
  // How often the page was emptied.
  let emptied = 0;
  // Who waits for the next news. They hear `false` when there will be none.
  const waiting = [];

  // The body of an answer, read as `kind`. An answer to a question from before
  // the page was emptied ends like one that was called off.
  async function ask(path, kind, options = {}) {
    const before = emptied;
    const response = await fetchPhotos(URL_OF_PHOTOS + path, {
      ...options,
      cache: "no-store",
      headers: { ...(options.headers || {}), "x-elastos-home-token": getHomeToken() },
    });
    if (response.ok) {
      const body = await response[kind]();
      if (before !== emptied) throw new DOMException("The page was emptied.", "AbortError");
      return body;
    }
    if (isShut(response.status)) empty();
    const said = await response.json().catch(() => ({}));
    // Home's front door says "Unlock Home first." in a field of its own.
    const words = said.message || (response.status === 423 && said.error);
    const error = new Error(words || say.english("library.home_cannot_show_your_photos_right_now_try"));
    error.status = response.status;
    error.code = said.code || "";
    throw error;
  }

  function keepPicture(photo) {
    const known = pictures.get(photo.id);
    if (known?.mark === photo.mark) {
      // The last one used goes last.
      pictures.delete(photo.id);
      pictures.set(photo.id, known);
    } else {
      if (known) URL.revokeObjectURL(known.url);
      pictures.delete(photo.id);
      if (photo.picture) pictures.set(photo.id, { mark: photo.mark, url: URL.createObjectURL(photo.picture) });
    }
    delete photo.picture;
    for (const [id, old] of pictures) {
      if (pictures.size <= MOST_PICTURES) break;
      URL.revokeObjectURL(old.url);
      pictures.delete(id);
    }
  }

  function pictureOf(photo) {
    const known = photo && pictures.get(photo.id);
    return known && known.mark === photo.mark ? known.url : "";
  }

  // Pictures that were here and had to make room for others.
  function lost(nth) {
    for (let index = nth * PART; index < (nth + 1) * PART; index += 1) {
      const photo = rows.get(index);
      if (photo && ["whole", "part"].includes(photo.shown) && !pictureOf(photo)) return true;
    }
    return false;
  }

  // Asks for the photos from `from` to `to`, unless they are here already. What
  // is closest to `first`, the top of the screen, comes first.
  function want(from, to, first = from) {
    const next = [];
    for (let nth = Math.floor(from / PART); nth * PART < Math.min(to, sums.total); nth += 1) {
      const state = parts.get(nth);
      const finished = state?.waiting && state.made !== sums.made;
      if (!state || (!state.busy && (finished || lost(nth)))) next.push(nth);
    }
    const far = (nth) => Math.abs(nth - Math.floor(first / PART));
    wanted = next.sort((one, other) => far(one) - far(other));
    pump();
  }

  function pump() {
    while (running < AT_ONCE && wanted.length) {
      const nth = wanted.shift();
      running += 1;
      load(nth).finally(() => {
        running -= 1;
        pump();
      });
    }
  }

  // `false` when Home has another order by now, which the news will bring.
  async function load(nth) {
    const { at, made } = sums;
    const state = { made, busy: true, waiting: false };
    parts.set(nth, state);
    try {
      const part = unbundle(await ask(`/part?at=${at}&from=${nth * PART}&max=${PART}`, "arrayBuffer"));
      if (at !== sums.at) return false;
      part.photos.forEach((photo, index) => {
        keepPicture(photo);
        rows.set(nth * PART + index, photo);
        state.waiting ||= photo.shown === "waiting";
      });
      onChange({ rows: true });
    } catch (error) {
      if (parts.get(nth) === state) parts.delete(nth);
      if (error.code === "conflict") return false;
      onTrouble(error);
    } finally {
      state.busy = false;
    }
    return true;
  }

  const news = () => (watching ? new Promise((resolve) => { waiting.push(resolve); }) : Promise.resolve(false));

  // Asks again and again; Home answers when something is new.
  function watch() {
    if (watching) return;
    const mine = (watching = { controller: new AbortController() });
    let since = "";
    (async () => {
      while (watching === mine) {
        try {
          const next = await ask(since, "json", { signal: mine.controller.signal });
          if (watching !== mine) return;
          take(next);
          since = `?at=${next.at}&made=${next.made}`;
        } catch (error) {
          if (watching !== mine) return;
          onTrouble(error);
          since = "";
          await new Promise((resolve) => { mine.wake = resolve; window.setTimeout(resolve, AGAIN_AFTER); });
        }
      }
    })();
  }

  function take(next, gone = false) {
    const moved = gone || next.at !== sums.at;
    if (moved) {
      rows = new Map();
      parts.clear();
    }
    sums = next;
    onChange({ sums: true, moved, gone });
    waiting.splice(0).forEach((heard) => heard(true));
  }

  // These photos went away by the hand of the person. Home says the same a
  // moment later; until then every photo after them moves up here.
  function drop(ids) {
    for (const id of ids) {
      const index = indexOf(id);
      if (index < 0) continue;
      const left = new Map();
      for (const [at, photo] of rows) if (at !== index) left.set(at > index ? at - 1 : at, photo);
      rows = left;
      let from = 0;
      const months = sums.months.flatMap(([month, count]) => {
        const here = index >= from && index < from + count;
        from += count;
        return here ? (count > 1 ? [[month, count - 1]] : []) : [[month, count]];
      });
      sums = { ...sums, months, total: sums.total - 1 };
    }
    parts.clear();
    onChange({ sums: true, moved: true });
  }

  function indexOf(id) {
    for (const [index, photo] of rows) if (photo.id === id) return index;
    return -1;
  }

  function stop() {
    const old = watching;
    watching = null;
    old?.controller.abort();
    old?.wake?.();
    waiting.splice(0).forEach((heard) => heard(false));
  }

  function forget() {
    stop();
    empty();
  }

  function empty() {
    emptied += 1;
    wanted = [];
    for (const { url } of pictures.values()) URL.revokeObjectURL(url);
    pictures.clear();
    take({ ...NOTHING }, true);
  }

  // Small pictures of files that a folder shows.
  async function named(ids) {
    const query = ids.map((id) => `id=${encodeURIComponent(id)}`).join("&");
    let photos;
    try {
      ({ photos } = unbundle(await ask(`/part?${query}`, "arrayBuffer")));
    } catch (error) {
      if (error.name === "AbortError") return [];
      throw error;
    }
    for (const photo of photos) keepPicture(photo);
    return photos;
  }

  const large = (id, signal) => ask(`/picture?name=${encodeURIComponent(`photo-large:${id}`)}`, "blob", { signal });

  async function turn(id) {
    const { photo } = await ask("/turn", "json", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ id, quarters: 1 }),
    });
    return photo;
  }

  // One photo by its place in the order, fetched when it is not here yet.
  async function photoAt(index) {
    while (index >= 0 && index < sums.total && !rows.has(index)) {
      const { at } = sums;
      const same = await load(Math.floor(index / PART));
      if (same || (at === sums.at && !(await news()))) break;
    }
    return rows.get(index) || null;
  }

  // Where a photo stands now, -1 when it is not among them any more.
  async function placeOf(id) {
    for (;;) {
      const known = indexOf(id);
      if (known >= 0) return known;
      const { at } = sums;
      let said;
      try {
        said = await ask(`/place?id=${encodeURIComponent(id)}`, "json");
      } catch (error) {
        if (error.status === 404) return -1;
        throw error;
      }
      if (said.at === sums.at) return said.place ?? -1;
      if (at === sums.at && !(await news())) return -1;
    }
  }

  return {
    drop,
    empty,
    forget,
    indexOf,
    large,
    named,
    photoAt,
    pictureOf,
    placeOf,
    row: (index) => rows.get(index),
    stop,
    get sums() { return sums; },
    turn,
    want,
    watch,
  };
}
