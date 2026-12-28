// Rows for a very large folder: only those near what is on the screen are in
// the page. The space of the others stays, so the scroll bar tells the truth
// and any place in the folder is one movement away. All rows of a view have
// one height, which is what makes this exact.

/** A folder with more items than this shows its rows through a window. */
export const ROW_WINDOW_THRESHOLD = 2_000;
const FEWEST_LINES_AROUND = 20;

/** Which items to build, and how much space the others take, for a scroll position. */
export function rowsAround({ count, columns, lineHeight, top, height }) {
  const lines = Math.ceil(count / columns);
  const around = Math.max(Math.ceil(height / lineHeight), FEWEST_LINES_AROUND);
  const place = Math.min(Math.max(top, 0), Math.max(lines * lineHeight - height, 0));
  let first = Math.max(Math.floor(place / lineHeight) - around, 0);
  // The space above is one element, so an odd first line keeps each stripe of
  // the list on its own row.
  if (first > 0 && first % 2 === 0) first -= 1;
  const last = Math.min(Math.ceil((place + height) / lineHeight) + around, lines);
  return {
    from: first * columns,
    to: Math.min(last * columns, count),
    above: first * lineHeight,
    below: (lines - last) * lineHeight,
  };
}

export function createRowWindow({ content, renderHeader, renderObject }) {
  const above = space();
  const below = space();
  let shown = null;
  let frame = 0;

  content.addEventListener("scroll", schedule, { passive: true });
  window.addEventListener("resize", () => {
    if (shown) show(shown.objects, content.scrollTop);
  });

  function space() {
    const element = document.createElement("div");
    element.className = "row-space";
    element.setAttribute("aria-hidden", "true");
    return element;
  }

  /** Measures one real row, because the height follows the view, the theme and the device. */
  function measure(object) {
    const row = renderObject(object);
    content.replaceChildren(row);
    const style = getComputedStyle(row);
    const lineHeight = row.offsetHeight + Number.parseFloat(style.marginTop) + Number.parseFloat(style.marginBottom);
    const columns = content.dataset.view === "list" ? 1
      : getComputedStyle(content).gridTemplateColumns.split(" ").length;
    return { lineHeight: lineHeight || 24, columns };
  }

  function show(objects, top = 0) {
    const focused = content.contains(document.activeElement) ? document.activeElement : null;
    const size = measure(objects[0]);
    const range = rowsAround({ ...size, count: objects.length, top, height: content.clientHeight });
    const rows = objects.slice(range.from, range.to).map(renderObject);
    shown = { objects, ...size, ...range, rows };
    const parts = content.dataset.view === "list" ? [renderHeader()] : [];
    content.replaceChildren(...parts, ...(range.above ? [above] : []), ...rows, below);
    sizeSpaces();
    content.scrollTop = top;
    // The shortcuts of a selected row go on when that row leaves the page.
    content.tabIndex = -1;
    if (focused) (content.contains(focused) ? focused : content).focus({ preventScroll: true });
    return rows.length;
  }

  function sizeSpaces() {
    above.style.height = `${shown.above}px`;
    below.style.height = `${shown.below}px`;
  }

  function schedule() {
    if (!shown || frame) return;
    frame = window.requestAnimationFrame(() => {
      frame = 0;
      if (shown) follow();
    });
  }

  function follow() {
    const { objects, columns, lineHeight } = shown;
    const range = rowsAround({ count: objects.length, columns, lineHeight, top: content.scrollTop, height: content.clientHeight });
    if (range.from === shown.from && range.to === shown.to) return;
    // A name that is being edited keeps its field, wherever the folder is scrolled to.
    if (shown.rows.some((row) => row.querySelector(".rename-input"))) {
      if (range.from > shown.from) Object.assign(range, { from: shown.from, above: shown.above });
      if (range.to < shown.to) Object.assign(range, { to: shown.to, below: shown.below });
    }
    const apart = range.from >= shown.to || range.to <= shown.from;
    const stay = apart ? { from: range.from, to: range.from } : { from: Math.max(range.from, shown.from), to: Math.min(range.to, shown.to) };
    const kept = apart ? [] : shown.rows.slice(stay.from - shown.from, stay.to - shown.from);
    const staying = new Set(kept);
    for (const row of shown.rows) {
      if (staying.has(row)) continue;
      if (row.contains(document.activeElement)) content.focus({ preventScroll: true });
      row.remove();
    }
    const before = objects.slice(range.from, stay.from).map(renderObject);
    const after = objects.slice(stay.to, range.to).map(renderObject);
    if (range.above && !above.isConnected) (kept[0] || below).before(above);
    if (!range.above) above.remove();
    (kept[0] || below).before(...before);
    below.before(...after);
    shown = { ...shown, ...range, rows: [...before, ...kept, ...after] };
    sizeSpaces();
  }

  return {
    show,
    stop() {
      if (!shown) return;
      shown = null;
      content.removeAttribute("tabindex");
    },
    active: () => Boolean(shown),
    built: () => (shown ? shown.objects.slice(shown.from, shown.to) : []),
    /** The first item on the screen, to stay there when the view changes. */
    firstOnScreen: () => (shown ? Math.floor(content.scrollTop / shown.lineHeight) * shown.columns : 0),
    /** Brings one item to the screen, if it is not there. */
    reveal(index) {
      if (!shown || index < 0) return;
      const line = Math.floor(index / shown.columns) * shown.lineHeight;
      if (line < content.scrollTop || line + shown.lineHeight > content.scrollTop + content.clientHeight) {
        content.scrollTop = Math.max(line - content.clientHeight / 2, 0);
      }
      follow();
    },
  };
}
