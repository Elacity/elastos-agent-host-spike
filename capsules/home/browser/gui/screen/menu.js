// Menus: beside what opened them, or from the bottom on a phone. The keys are
// the ones of docs/UI_V03.md.
import { icon } from "./icons.js";
import { alongKey, focusedBy, make, menuLeft } from "./words.js";

/** The menus of one window. They stand in `over` and leave its edges free. */
export function createMenus({ over, life }) {
  let open = null;

  function close(returnFocus = true) {
    if (!open) return;
    const { layers, opener, closed } = open;
    open = null;
    for (const layer of layers) layer.box.remove();
    document.removeEventListener("pointerdown", outside, true);
    opener?.setAttribute?.("aria-expanded", "false");
    if (returnFocus) opener?.focus?.({ preventScroll: true });
    closed?.();
  }

  function outside(event) {
    const way = event.composedPath();
    if (!open.layers.some((layer) => way.includes(layer.box))) close(false);
  }

  /**
   * items: [{ id, label, icon, enabled, checked, danger, copies, below }].
   * `below` is another list. `chosen` gets the item.
   */
  function show({ label, items, opener, at, chosen, closed, phone }) {
    close(false);
    open = { layers: [], opener, closed, chosen, phone };
    opener?.setAttribute?.("aria-expanded", "true");
    document.addEventListener("pointerdown", outside, true);
    layer(label, items, at || opener.getBoundingClientRect(), null);
  }

  function layer(label, items, at, from) {
    const box = make("div", open.phone ? "s-menu s-sheet" : "s-menu", {
      role: "menu", "aria-label": label, tabindex: "-1",
    });
    const rows = items.map((item) => {
      const kind = item.checked === null || item.checked === undefined ? "menuitem" : "menuitemcheckbox";
      const row = make("div", `s-item${item.danger ? " s-danger" : ""}`, {
        role: kind, tabindex: "-1",
        "aria-checked": kind === "menuitemcheckbox" ? String(item.checked) : undefined,
        "aria-disabled": item.enabled ? undefined : "true",
        "aria-haspopup": item.below ? "menu" : undefined,
        "data-id": item.id,
      });
      const mark = make("span", "s-mark");
      if (item.checked) mark.append(icon("check"));
      else if (item.icon) mark.append(icon(item.icon));
      const words = make("span", "s-item-words");
      words.textContent = item.label;
      row.append(mark, words);
      if (item.below) row.append(icon("forward"));
      row.addEventListener("click", () => choose(item, row));
      row.addEventListener("pointermove", (event) => {
        if (event.pointerType === "mouse" && focusedBy(row) !== row) row.focus({ preventScroll: true });
      });
      return row;
    });
    box.append(...rows);
    const own = { box, rows, items, from };
    box.addEventListener("keydown", (event) => keys(event, own));
    over.append(box);
    if (!open.phone) place(box, at, from);
    open.layers.push(own);
    (rows.find((row) => row.getAttribute("aria-disabled") !== "true") || box).focus({ preventScroll: true });
  }

  function place(box, at, from) {
    const { width, height } = box.getBoundingClientRect();
    // Places in the window, wherever that stands in the page.
    const { left: x, top: y, width: wide, height: high } = over.getBoundingClientRect();
    const left = menuLeft(at, { x, wide, width }, Boolean(from));
    let top = (from ? at.top - 4 : at.bottom + 4) - y;
    if (top + height > high - 8) top = from ? high - height - 8 : at.top - y - height - 4;
    box.style.left = `${Math.max(8, Math.min(left, wide - width - 8))}px`;
    box.style.top = `${Math.max(8, Math.min(top, high - height - 8))}px`;
  }

  function choose(item, row) {
    if (!item.enabled) return;
    if (item.below) {
      layer(item.label, item.below, row.getBoundingClientRect(), row);
      return;
    }
    const { chosen } = open;
    close();
    chosen(item);
  }

  function back(own) {
    if (!own.from) {
      close();
      return;
    }
    open.layers.pop();
    own.box.remove();
    own.from.focus({ preventScroll: true });
  }

  let typed = { text: "", at: 0 };

  function keys(event, own) {
    const usable = own.rows.filter((row) => row.getAttribute("aria-disabled") !== "true");
    const has = focusedBy(own.box);
    const at = usable.indexOf(has);
    const go = (place) => usable.at(place % usable.length)?.focus({ preventScroll: true });
    const item = own.items[own.rows.indexOf(has)];
    event.stopPropagation();
    switch (alongKey(event.key)) {
      case "ArrowDown": go(at + 1); break;
      case "ArrowUp": go(at - 1); break;
      case "Home": go(0); break;
      case "End": go(-1); break;
      case "Escape": back(own); break;
      case "ArrowLeft": if (own.from) back(own); break;
      case "ArrowRight": if (item?.below) choose(item, has); break;
      case "Enter": case " ": if (item) choose(item, has); break;
      case "Tab": close(); return;
      default: {
        if (event.key.length !== 1 || event.ctrlKey || event.metaKey) return;
        const now = Date.now();
        typed = { text: now - typed.at < 700 ? typed.text + event.key : event.key, at: now };
        const wanted = typed.text.toLowerCase();
        // The same letter again goes on to the next item that begins with it.
        const from = typed.text.length === 1 ? at + 1 : Math.max(0, at);
        [...usable.slice(from), ...usable.slice(0, from)]
          .find((row) => row.textContent.toLowerCase().startsWith(wanted))?.focus({ preventScroll: true });
      }
    }
    event.preventDefault();
  }

  life.ends(() => close(false));
  return { open: show, close, isOpen: () => open !== null };
}
