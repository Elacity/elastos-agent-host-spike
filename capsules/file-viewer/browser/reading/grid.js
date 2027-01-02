// Shows a table of any length. Only the cells in view stand on the page, so
// two hundred thousand rows scroll like twenty.

import "../words.js";
import { add } from "./flow.js";
import { columnName } from "./sheets.js";

const ROW = 30;
const HEAD = 28;
const MIN_WIDTH = 56;
const MAX_WIDTH = 420;
/** Browsers draw nothing below this height, so a longer table is scrolled in steps. */
const MAX_HEIGHT = 12_000_000;
const MARGIN = 12;

const wordsOf = (cell) => (typeof cell === "string" ? cell : cell?.words || "");
// A table as text does not say what a number is. It only stands at the right then.
const NUMBER = /^[-+]?\d[\d.,' ]{0,24}(?: ?[%€$£¥])?$/;
const isNumber = (cell) => (typeof cell === "string" ? NUMBER.test(cell) : Boolean(cell?.isNumber));

/** Widths that fit the first rows, and some of all others, from their letters. */
export function columnWidths(rows, count, wished = []) {
  const widths = [];
  const looked = rows.slice(0, 200);
  const step = Math.max(Math.floor(rows.length / 400), 1);
  for (let at = 200; at < rows.length; at += step) looked.push(rows[at]);
  for (let column = 0; column < count; column += 1) {
    let most = 0;
    for (const row of looked) {
      const words = wordsOf(row[column]);
      const end = words.indexOf("\n");
      most = Math.max(most, end < 0 ? words.length : end);
    }
    const own = wished[column] ? wished[column] * 7 + 12 : 0;
    widths.push(Math.round(Math.min(Math.max(own, Math.min(most, 48) * 7.6 + 22, MIN_WIDTH), MAX_WIDTH)));
  }
  return widths;
}

/** The columns between two points across, from the points where each begins. */
export function between(starts, from, to) {
  let first = 0;
  let last = starts.length - 1;
  while (first < last) {
    const middle = (first + last + 1) >> 1;
    if (starts[middle] <= from) first = middle;
    else last = middle - 1;
  }
  let end = first;
  while (end < starts.length && starts[end] < to) end += 1;
  return [first, end];
}

export function createGrid(parent, sheet) {
  const { rows, numbers = [], hiddenColumns = new Set(), widths: wished = [] } = sheet;
  let count = 0;
  for (const row of rows) count = Math.max(count, row.length);
  const columns = [];
  for (let at = 0; at < count; at += 1) if (!hiddenColumns.has(at)) columns.push(at);
  const all = columnWidths(rows, count, wished);
  const widths = columns.map((column) => all[column]);
  const starts = [0];
  for (const width of widths) starts.push(starts[starts.length - 1] + width);
  const wide = starts.pop();
  const lastNumber = numbers[rows.length - 1] ?? rows.length;
  const side = Math.max(String(lastNumber).length * 8.5 + 18, 40);

  const box = add(parent, "div", "grid");
  box.tabIndex = 0;
  box.setAttribute("role", "grid");
  box.setAttribute("aria-label", sheet.name || say("file-viewer.table"));
  box.setAttribute("aria-rowcount", String(rows.length));
  box.setAttribute("aria-colcount", String(columns.length));
  const space = add(box, "div", "grid-space");
  const full = rows.length * ROW;
  const tall = Math.min(full, MAX_HEIGHT);
  space.style.width = `${side + wide}px`;
  space.style.height = `${HEAD + tall}px`;
  const head = add(space, "div", "grid-head");
  head.setAttribute("role", "row");
  head.style.width = `${side + wide}px`;
  const corner = add(head, "span", "grid-corner");
  corner.style.width = `${side}px`;
  const body = add(space, "div", "grid-body");
  const cellBar = add(parent, "div", "cell-bar");
  const cellName = add(cellBar, "strong");
  const cellWords = add(cellBar, "span");
  cellWords.dir = "auto";

  let chosen = null;
  let drawn = "";

  // A table taller than a page can be: the way down is stretched over all rows.
  const rowAt = (top) => (full <= tall ? top / ROW
    : (top / Math.max(tall - box.clientHeight + HEAD, 1)) * Math.max(rows.length - box.clientHeight / ROW, 0));

  function draw() {
    const high = box.clientHeight;
    const first = Math.min(Math.max(Math.floor(rowAt(box.scrollTop)), 0), Math.max(rows.length - 1, 0));
    const from = Math.max(first - MARGIN, 0);
    const to = Math.min(first + Math.ceil(high / ROW) + MARGIN, rows.length);
    const [left, right] = columns.length
      ? between(starts, box.scrollLeft - 300, box.scrollLeft + box.clientWidth + 300) : [0, 0];
    const now = `${from}:${to}:${left}:${right}:${full > tall ? Math.round(box.scrollTop) : 0}`;
    if (now === drawn) return;
    drawn = now;
    // Where the first row stands: on its own place, or beside the scroll point.
    const top = full <= tall ? from * ROW
      : box.scrollTop - (rowAt(box.scrollTop) - from) * ROW;
    const lines = document.createDocumentFragment();
    for (let at = from; at < to; at += 1) {
      const line = add(lines, "div", at === 0 && sheet.firstIsHeading ? "grid-row first" : "grid-row");
      line.setAttribute("role", "row");
      line.setAttribute("aria-rowindex", String(at + 1));
      line.style.transform = `translateY(${top + (at - from) * ROW}px)`;
      const number = add(line, "span", "grid-number", String(numbers[at] ?? at + 1));
      number.setAttribute("role", "rowheader");
      number.style.width = `${side}px`;
      for (let index = left; index < right; index += 1) {
        const cell = rows[at][columns[index]];
        const words = wordsOf(cell);
        const place = add(line, "span", isNumber(cell) ? "grid-cell number" : "grid-cell", words.slice(0, 300));
        if (cell?.isBold) place.classList.add("bold");
        place.setAttribute("role", "gridcell");
        place.setAttribute("aria-colindex", String(index + 1));
        place.dir = "auto";
        place.style.left = `${side + starts[index]}px`;
        place.style.width = `${widths[index]}px`;
        place.dataset.row = String(at);
        place.dataset.column = String(index);
        if (chosen && chosen.row === at && chosen.column === index) {
          place.classList.add("chosen");
          place.setAttribute("aria-selected", "true");
          place.id = "chosen-cell";
        }
      }
    }
    body.replaceChildren(lines);
    head.replaceChildren(corner);
    for (let index = left; index < right; index += 1) {
      const name = add(head, "span", "grid-letter", columnName(columns[index]));
      name.setAttribute("role", "columnheader");
      name.style.left = `${side + starts[index]}px`;
      name.style.width = `${widths[index]}px`;
    }
    if (body.querySelector("#chosen-cell")) box.setAttribute("aria-activedescendant", "chosen-cell");
    else box.removeAttribute("aria-activedescendant");
  }

  function choose(row, column, show = true) {
    if (!rows.length || !columns.length) return;
    chosen = {
      row: Math.min(Math.max(row, 0), rows.length - 1),
      column: Math.min(Math.max(column, 0), columns.length - 1),
    };
    cellName.textContent = `${columnName(columns[chosen.column])}${numbers[chosen.row] ?? chosen.row + 1}`;
    cellWords.textContent = wordsOf(rows[chosen.row][columns[chosen.column]]);
    if (show) {
      const high = box.clientHeight - HEAD;
      if (full <= tall) {
        const top = chosen.row * ROW;
        if (top < box.scrollTop) box.scrollTop = top;
        else if (top + ROW > box.scrollTop + high) box.scrollTop = top + ROW - high;
      } else {
        const first = rowAt(box.scrollTop);
        if (chosen.row < first || chosen.row > first + high / ROW - 1) {
          const wanted = chosen.row < first ? chosen.row : chosen.row - high / ROW + 1;
          box.scrollTop = (wanted / Math.max(rows.length - box.clientHeight / ROW, 1))
            * (tall - box.clientHeight + HEAD);
        }
      }
      const left = starts[chosen.column];
      const width = widths[chosen.column];
      if (left < box.scrollLeft) box.scrollLeft = left;
      else if (left + width > box.scrollLeft + box.clientWidth - side) {
        box.scrollLeft = left + width - box.clientWidth + side;
      }
    }
    drawn = "";
    draw();
  }

  box.addEventListener("scroll", () => requestAnimationFrame(draw), { passive: true });
  box.addEventListener("pointerdown", (event) => {
    const cell = event.target.closest?.(".grid-cell");
    if (cell) choose(Number(cell.dataset.row), Number(cell.dataset.column), false);
  });
  box.addEventListener("focus", () => { if (!chosen) choose(0, 0, false); });
  box.addEventListener("keydown", (event) => {
    if (event.metaKey || event.altKey || (event.ctrlKey && !["Home", "End"].includes(event.key))) return;
    const now = chosen || { row: 0, column: 0 };
    const page = Math.max(Math.floor((box.clientHeight - HEAD) / ROW) - 1, 1);
    const next = {
      ArrowDown: [now.row + 1, now.column],
      ArrowUp: [now.row - 1, now.column],
      ArrowRight: [now.row, now.column + 1],
      ArrowLeft: [now.row, now.column - 1],
      PageDown: [now.row + page, now.column],
      PageUp: [now.row - page, now.column],
      Home: [event.ctrlKey ? 0 : now.row, 0],
      End: [event.ctrlKey ? rows.length - 1 : now.row, columns.length - 1],
    }[event.key];
    if (!next) return;
    event.preventDefault();
    choose(next[0], next[1]);
  });
  const copy = (event) => {
    if (!chosen || String(document.getSelection()) || !event.clipboardData) return;
    event.clipboardData.setData("text/plain", cellWords.textContent);
    event.preventDefault();
  };
  document.addEventListener("copy", copy);
  const sizes = new ResizeObserver(() => {
    drawn = "";
    draw();
  });
  sizes.observe(box);
  draw();

  /** Chooses the next cell with these words; `{at, of}`. */
  let found = { words: "", places: [], at: -1 };
  function find(words, back = false) {
    const wanted = words.trim().toLowerCase();
    if (found.words !== wanted) {
      const places = [];
      if (wanted) {
        rows.forEach((row, at) => columns.forEach((column, index) => {
          if (places.length < 10_000 && wordsOf(row[column]).toLowerCase().includes(wanted)) {
            places.push([at, index]);
          }
        }));
      }
      found = { words: wanted, places, at: back ? 0 : -1 };
    }
    if (!found.places.length) return { at: 0, of: 0 };
    found.at = (found.at + (back ? -1 : 1) + found.places.length) % found.places.length;
    choose(...found.places[found.at]);
    return { at: found.at + 1, of: found.places.length };
  }

  return {
    find,
    focus: () => box.focus({ preventScroll: true }),
    release() {
      sizes.disconnect();
      document.removeEventListener("copy", copy);
      box.remove();
      cellBar.remove();
    },
  };
}
