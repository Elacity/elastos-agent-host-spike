// Shows a PDF, page under page, with words that can be marked, copied and
// found. The pages are read and drawn by pdf.js, which this project already
// carries for its protected files (`vendor/pdfjs/README.md`).
//
// Only the pages near the view are drawn. The others keep their place empty.

import "../words.js";
import { add } from "./flow.js";

const VERSION = "pdfjs-4.10.38";
/** Points of one drawing. More than this and phones draw nothing at all. */
const MAX_POINTS = 16_000_000;
/** Drawn pages kept on each side of the one in view. */
const KEPT = 3;
const GAP = 14;
const LEAST = 0.25;
const MOST = 5;

let library = null;

async function loadLibrary() {
  if (library) return library;
  const drawing = await import(`./vendor/pdfjs/pdf.min.mjs?v=${VERSION}`);
  // The reading half is handed over on this thread: a page without an origin
  // cannot start a background thread (`vendor/pdfjs/README.md`).
  if (!globalThis.pdfjsWorker) {
    const { WorkerMessageHandler } = await import(`./vendor/pdfjs/pdf.worker.min.mjs?v=${VERSION}`);
    globalThis.pdfjsWorker = { WorkerMessageHandler };
  }
  library = drawing;
  return library;
}

/** Letters to compare: small, with one space for any gap, and where each came from. */
export function searchable(pieces) {
  let words = "";
  const from = [];
  pieces.forEach((piece, index) => {
    const text = piece.str + (piece.hasEOL ? " " : "");
    for (let at = 0; at < text.length; at += 1) {
      const sign = text[at];
      if (/\s/.test(sign)) {
        if (words.endsWith(" ") || !words) continue;
        words += " ";
        from.push([index, Math.min(at, piece.str.length)]);
        continue;
      }
      // A soft hyphen is no letter. "\ufb01" is drawn as one sign and typed as two.
      if (sign === "\u00ad") continue;
      for (const letter of sign.normalize("NFKC").toLowerCase()) {
        words += letter;
        for (let half = 0; half < letter.length; half += 1) from.push([index, Math.min(at, piece.str.length)]);
      }
    }
  });
  return { words, from };
}

export function placesOf(words, wanted) {
  const places = [];
  for (let at = words.indexOf(wanted); at >= 0 && wanted; at = words.indexOf(wanted, at + wanted.length)) {
    places.push(at);
  }
  return places;
}

export function pdfFinder(find) {
  let pending;
  return (raw, back = false) => {
    const words = searchable([{ str: raw }]).words.trim();
    if (pending?.words === words) return pending.result;
    const result = find(words, back).finally(() => {
      if (pending?.result === result) pending = undefined;
    });
    pending = { words, result };
    return result;
  };
}

export async function showPdf({ stage, bytes, tell, askPassword }) {
  const pdf = await loadLibrary();
  const task = pdf.getDocument({
    data: bytes,
    isEvalSupported: false,
    disableAutoFetch: true,
    disableStream: true,
    enableXfa: false,
    // No fonts and no character maps come with Viewer, so the ones of the
    // device stand in for a font that the file only names.
    useSystemFonts: true,
  });
  task.onPassword = (answer, reason) => {
    askPassword(reason === pdf.PasswordResponses.INCORRECT_PASSWORD).then(answer);
  };
  let file;
  try {
    file = await task.promise;
  } catch (error) {
    throw Object.assign(new Error("damaged"), { why: "damaged", cause: error });
  }
  const count = file.numPages;
  const first = await file.getPage(1);
  const guess = first.getViewport({ scale: 1 });

  const scroller = add(stage, "div", "pages");
  scroller.tabIndex = 0;
  scroller.setAttribute("role", "document");
  const list = add(scroller, "div", "pages-list");
  const pages = [];
  let wish = "width";
  let scale = 1;
  let current = 0;
  let over = false;

  for (let index = 0; index < count; index += 1) {
    const holder = add(list, "section", "page");
    holder.dataset.index = String(index);
    holder.setAttribute("aria-label", say("file-viewer.page_index", { index: index + 1 }));
    pages.push({ index, holder, width: guess.width, height: guess.height, known: index === 0,
      drawn: 0, drawing: null, canvas: null, text: null });
  }

  function wishedScale() {
    if (typeof wish === "number") return wish;
    const page = pages[current];
    const wide = Math.max(scroller.clientWidth - 2 * GAP, 100);
    const across = wide / page.width;
    // On a wide window a page is a little larger than on paper, not larger still.
    if (wish === "width") return Math.min(across, Math.max(1.5, 900 / page.width));
    return Math.min(across, Math.max(scroller.clientHeight - 2 * GAP, 100) / page.height);
  }

  function size(page) {
    page.holder.style.width = `${Math.floor(page.width * scale)}px`;
    page.holder.style.height = `${Math.floor(page.height * scale)}px`;
  }

  // Keeps the same words in view while the pages change their size.
  function layout(next) {
    const page = pages[current];
    const inside = (scroller.scrollTop - page.holder.offsetTop) / Math.max(page.holder.offsetHeight, 1);
    const middle = (scroller.scrollLeft + scroller.clientWidth / 2) / Math.max(scroller.scrollWidth, 1);
    scale = next;
    list.style.setProperty("--scale-factor", String(scale));
    for (const one of pages) size(one);
    scroller.scrollTop = page.holder.offsetTop + inside * page.holder.offsetHeight;
    scroller.scrollLeft = middle * scroller.scrollWidth - scroller.clientWidth / 2;
    tell({ is: "zoom", percent: Math.round(scale * 100 * (72 / 96)) });
  }

  function forget(page) {
    page.drawing?.cancel();
    page.drawing = null;
    if (page.canvas) {
      page.canvas.width = 0;
      page.canvas.height = 0;
    }
    page.canvas = null;
    page.text = null;
    page.drawn = 0;
    page.holder.replaceChildren();
  }

  async function draw(page) {
    if (over || page.drawing || page.drawn === scale) return;
    const wanted = scale;
    let stopped = false;
    let render = null;
    let words = null;
    page.drawing = { cancel() {
      stopped = true;
      render?.cancel();
      words?.cancel();
    } };
    const mine = page.drawing;
    try {
      const sheet = await file.getPage(page.index + 1);
      if (stopped) return;
      const natural = sheet.getViewport({ scale: 1 });
      if (!page.known || natural.width !== page.width || natural.height !== page.height) {
        page.known = true;
        const before = page.holder.offsetHeight;
        page.width = natural.width;
        page.height = natural.height;
        size(page);
        // A page above the view that turns out taller does not push the view.
        if (page.holder.offsetTop + before < scroller.scrollTop) {
          scroller.scrollTop += page.holder.offsetHeight - before;
        }
      }
      const viewport = sheet.getViewport({ scale: wanted });
      const points = viewport.width * viewport.height;
      const dense = Math.min(globalThis.devicePixelRatio || 1, 3, Math.sqrt(MAX_POINTS / Math.max(points, 1)));
      const canvas = document.createElement("canvas");
      canvas.width = Math.max(1, Math.floor(viewport.width * dense));
      canvas.height = Math.max(1, Math.floor(viewport.height * dense));
      const context = canvas.getContext("2d", { alpha: false });
      if (!context) throw new Error(say.english("file-viewer.no_drawing"));
      render = sheet.render({
        canvasContext: context,
        viewport,
        transform: dense === 1 ? undefined : [dense, 0, 0, dense, 0, 0],
      });
      await render.promise;
      if (stopped) return;
      const layer = document.createElement("div");
      layer.className = "textLayer";
      const content = await sheet.getTextContent();
      if (stopped) return;
      page.holder.replaceChildren(canvas, layer);
      page.canvas = canvas;
      page.drawn = wanted;
      words = new pdf.TextLayer({ textContentSource: content, container: layer, viewport });
      await words.render();
      if (stopped) return;
      page.text = { divs: words.textDivs, pieces: content.items.filter((item) => item.str !== undefined) };
      mark(page);
      await links(page, sheet, viewport);
      sheet.cleanup();
    } catch (error) {
      if (stopped || error?.name === "RenderingCancelledException") return;
      page.drawn = wanted;
      page.holder.replaceChildren();
      add(page.holder, "p", "page-failed", say("file-viewer.this_page_could_not_be_drawn"));
    } finally {
      if (page.drawing === mine) page.drawing = null;
    }
  }

  async function links(page, sheet, viewport) {
    const notes = await sheet.getAnnotations({ intent: "display" });
    if (page.drawn !== scale) return;
    for (const note of notes) {
      if (note.subtype !== "Link" || !(note.url || note.dest)) continue;
      const [x1, y1, x2, y2] = viewport.convertToViewportRectangle(note.rect);
      const link = add(page.holder, "button", "page-link");
      link.type = "button";
      link.style.left = `${Math.min(x1, x2)}px`;
      link.style.top = `${Math.min(y1, y2)}px`;
      link.style.width = `${Math.abs(x2 - x1)}px`;
      link.style.height = `${Math.abs(y2 - y1)}px`;
      if (note.url) {
        link.title = note.url.slice(0, 300);
        link.setAttribute("aria-label", say("file-viewer.open_url", { url: note.url.slice(0, 200) }));
        link.addEventListener("click", () => tell({ is: "link", url: note.url }));
      } else {
        link.setAttribute("aria-label", say("file-viewer.go_to_another_page"));
        link.addEventListener("click", () => follow(note.dest).catch(() => {}));
      }
    }
  }

  async function follow(target) {
    const place = typeof target === "string" ? await file.getDestination(target) : target;
    if (!Array.isArray(place)) return;
    const index = typeof place[0] === "object" && place[0] ? await file.getPageIndex(place[0]) : Number(place[0]);
    if (Number.isSafeInteger(index)) go(index);
  }

  function go(index) {
    const page = pages[Math.min(Math.max(index, 0), count - 1)];
    scroller.scrollTop = page.holder.offsetTop - GAP;
    // The last pages may be too short to come to the top. They are chosen anyway.
    chosen = { at: scroller.scrollTop, index: page.index };
    look();
  }

  // Which page is in view, and which ones to draw: the view first, then around.
  let asked = false;
  let said = -1;
  let chosen = null;
  function look() {
    if (asked || over) return;
    asked = true;
    requestAnimationFrame(async () => {
      asked = false;
      if (over || !scroller.clientHeight) return;
      const middle = scroller.scrollTop + scroller.clientHeight / 2;
      let low = 0;
      let high = count - 1;
      while (low < high) {
        const at = (low + high + 1) >> 1;
        if (pages[at].holder.offsetTop <= middle) low = at;
        else high = at - 1;
      }
      if (chosen && Math.abs(chosen.at - scroller.scrollTop) > 2) chosen = null;
      current = chosen ? chosen.index : low;
      if (current !== said) {
        said = current;
        tell({ is: "at", index: current });
      }
      const order = [current, current + 1, current - 1, current + 2];
      for (const page of pages) {
        if ((page.drawn || page.drawing) && Math.abs(page.index - current) > KEPT) forget(page);
      }
      for (const index of order) {
        if (over || asked) return;
        if (pages[index]) await draw(pages[index]);
      }
    });
  }

  // -------------------------------------------------------------------------
  // Finding words
  // -------------------------------------------------------------------------

  const texts = new Map();
  let search = { words: "", hits: [], at: -1, run: 0 };
  const canMark = typeof Highlight === "function" && globalThis.CSS?.highlights;

  async function textOf(index) {
    if (!texts.has(index)) {
      const sheet = await file.getPage(index + 1);
      const content = await sheet.getTextContent();
      texts.set(index, searchable(content.items.filter((item) => item.str !== undefined)));
    }
    return texts.get(index);
  }

  function mark(page) {
    if (!canMark || !page.text) return;
    const all = CSS.highlights.get("found") || new Highlight();
    const now = CSS.highlights.get("found-now") || new Highlight();
    for (const range of [...all, ...now]) {
      if (page.holder.contains(range.startContainer) || !range.startContainer.isConnected) {
        all.delete(range);
        now.delete(range);
      }
    }
    if (search.words) {
      const { words, from } = searchable(page.text.pieces);
      const chosen = search.hits[search.at];
      placesOf(words, search.words).forEach((at, order) => {
        const start = from[at];
        const end = from[at + search.words.length - 1];
        const one = page.text.divs[start[0]]?.firstChild;
        const two = page.text.divs[end[0]]?.firstChild;
        if (one?.nodeType !== 3 || two?.nodeType !== 3) return;
        const range = document.createRange();
        range.setStart(one, Math.min(start[1], one.length));
        range.setEnd(two, Math.min(end[1] + 1, two.length));
        (chosen && chosen[0] === page.index && chosen[1] === order ? now : all).add(range);
      });
    }
    CSS.highlights.set("found", all);
    CSS.highlights.set("found-now", now);
  }

  async function find(words, back) {
    if (words !== search.words) {
      const run = search.run + 1;
      search = { words, hits: [], at: -1, run };
      for (let index = 0; words && index < count && search.hits.length < 10_000; index += 1) {
        let found;
        try {
          found = await textOf(index);
        } catch {
          continue;
        }
        if (over || search.run !== run) return null;
        placesOf(found.words, words).forEach((at, order) => search.hits.push([index, order]));
        if (index % 20 === 19) await new Promise((next) => { setTimeout(next, 0); });
      }
      if (over || search.run !== run) return null;
      if (search.hits.length) {
        const here = search.hits.findIndex(([index]) => index >= current);
        search.at = here < 0 ? 0 : here;
      }
    } else if (search.hits.length) {
      search.at = (search.at + (back ? -1 : 1) + search.hits.length) % search.hits.length;
    }
    for (const page of pages) if (page.text) mark(page);
    const hit = search.hits[search.at];
    if (!hit) return { at: 0, of: 0 };
    const page = pages[hit[0]];
    if (current !== hit[0]) go(hit[0]);
    await draw(page);
    const now = canMark ? [...(CSS.highlights.get("found-now") || [])][0] : null;
    const box = now?.getBoundingClientRect();
    if (box?.height) {
      const view = scroller.getBoundingClientRect();
      if (box.top < view.top + 20 || box.bottom > view.bottom - 20) {
        scroller.scrollTop += box.top - view.top - view.height / 3;
      }
    }
    return { at: search.at + 1, of: search.hits.length };
  }

  // -------------------------------------------------------------------------

  function zoom(by) {
    if (by === "width" || by === "page") wish = by;
    else if (by === "in" || by === "out") {
      wish = Math.min(Math.max(scale * (by === "in" ? 1.2 : 1 / 1.2), LEAST), MOST);
    } else if (typeof by === "number" && by > 0) wish = Math.min(Math.max(by, LEAST), MOST);
    redraw();
  }

  function redraw() {
    const next = wishedScale();
    if (Math.abs(next - scale) > 0.001) layout(next);
    for (const page of pages) page.drawing?.cancel();
    for (const page of pages) page.drawing = null;
    look();
  }

  scroller.addEventListener("scroll", look, { passive: true });
  let wide = 0;
  const sizes = new ResizeObserver(() => {
    if (scroller.clientWidth === wide && typeof wish === "number") return look();
    wide = scroller.clientWidth;
    return redraw();
  });
  layout(wishedScale());
  sizes.observe(scroller);
  look();

  return {
    count,
    unit: "page",
    go,
    zoom,
    find: pdfFinder(find),
    focus: () => scroller.focus({ preventScroll: true }),
    release() {
      over = true;
      sizes.disconnect();
      for (const page of pages) forget(page);
      if (canMark) CSS.highlights.clear();
      task.destroy();
      scroller.remove();
    },
  };
}
