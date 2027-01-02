// The left and the right edge of a screen with a mouse. At the right one Wallet
// comes in while the pointer rests there, and goes with it. At the left one two
// buttons lead to the desktops beside this one.
import "../words.js";
import { said } from "./words.js";

const RIGHT_PX = 16;
const LEFT_PX = 6;
const OPEN_MS = 100;
const CLOSE_MS = 220;
// Longer than the way in, so that the pointer is not outside while it slides.
const GRACE_MS = 540;

export function createEdges({ root, scene, tell, busy = () => false, life = null, doc = document, view = window }) {
  const did = (what) => tell([{ did: what }]);
  const mouse = (event) => event.pointerType === "mouse" && !view.matchMedia("(hover: none), (pointer: coarse)").matches;
  const rail = () => root.querySelector(".desk-rail[data-rail='wallet'][data-shown='true']");
  let opening = 0;
  let closing = 0;
  let inside = false;
  let asked = 0;

  const keep = (x) => {
    const box = rail()?.getBoundingClientRect();
    // Its place at rest: it can still be on its way in.
    return x >= view.innerWidth - RIGHT_PX || (box && x >= view.innerWidth - 8 - box.width - 2);
  };
  function leave() {
    closing ||= view.setTimeout(() => {
      closing = 0;
      if (inside) did({ edge: { inside: inside = false } });
    }, CLOSE_MS);
  }
  function atRight(event) {
    if (event.clientX >= view.innerWidth - RIGHT_PX) {
      view.clearTimeout(closing);
      closing = 0;
      if (inside || opening || rail()) return;
      opening = view.setTimeout(() => {
        opening = 0;
        inside = true;
        asked = did({ edge: { inside } });
        view.setTimeout(() => inside && !keep(last) && leave(), GRACE_MS);
      }, OPEN_MS);
      return;
    }
    view.clearTimeout(opening);
    opening = 0;
    if (!inside) return;
    if (keep(event.clientX)) {
      view.clearTimeout(closing);
      closing = 0;
    } else leave();
  }

  // -- the desktops beside this one ------------------------------------------

  const plate = doc.createElement("div");
  plate.className = "space-edge-peek desk-edge-peek";
  plate.hidden = true;
  plate.setAttribute("role", "group");
  plate.setAttribute("aria-label", say("home-gui.switch_space"));
  const buttons = [["space_before", "prev"], ["space_next", "next"]].map(([key, side]) => {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "space-edge-peek-btn";
    // It is for a mouse. The keys have Ctrl and an arrow for it.
    button.tabIndex = -1;
    const chevron = doc.createElement("span");
    chevron.className = `space-edge-peek-chevron space-edge-peek-chevron-${side}`;
    chevron.setAttribute("aria-hidden", "true");
    const label = doc.createElement("span");
    label.className = "space-edge-peek-label";
    button.append(chevron, label);
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      did({ key });
    });
    plate.append(button);
    return label;
  });
  root.append(plate);
  let peeking = 0;
  function atLeft(event) {
    const now = scene();
    const possible = now?.keys.includes("space_next") && now.panels.length === 0 && now.home === null;
    const open = !plate.hidden;
    const there = event.clientX <= (open ? plate.getBoundingClientRect().right + 4 : LEFT_PX);
    if (!possible || !there) {
      view.clearTimeout(peeking);
      peeking = 0;
      plate.hidden = true;
      return;
    }
    if (open) return paintPeek();
    peeking ||= view.setTimeout(() => {
      peeking = 0;
      paintPeek();
      plate.hidden = false;
    }, OPEN_MS);
    return undefined;
  }
  function paintPeek() {
    const { before, next } = scene().space;
    buttons[0].textContent = said(before);
    buttons[1].textContent = said(next);
  }

  let last = 0;
  doc.addEventListener("pointermove", (event) => {
    last = event.clientX;
    // A window that is dragged to an edge is meant for that edge.
    if (!mouse(event) || event.buttons !== 0 || busy()) return;
    atRight(event);
    atLeft(event);
  }, { passive: true });
  doc.documentElement.addEventListener("pointerleave", (event) => {
    last = event.clientX;
    view.clearTimeout(opening);
    opening = 0;
    plate.hidden = true;
    // Past the right edge the pointer is still beside Wallet.
    if (inside && !keep(event.clientX)) leave();
  }, { signal: life?.signal });
  return {
    /** The scene has changed: Wallet may have been closed by a press. */
    follow(now) {
      if (inside && now.turn >= asked && !rail()) inside = false;
      if (!plate.hidden) paintPeek();
    },
  };
}
