// What a page owes to everybody, measured in the page itself. Each function
// runs inside a frame (`frame.evaluate(outOfReach)`) and returns one line for
// each thing that a person would miss; nothing when all is well.

/** Everything that can be pressed or written into. */
const PRESSED = "a[href],button,input:not([type=hidden]),select,textarea,summary,[role=button],[role=link],[role=tab],[role=option],[role=switch],[role=radio],[role=checkbox],[role=menuitem],[role=slider]";
export const PLACES = PRESSED;

/**
 * Large text, or a low window: what a person cannot bring wholly onto the
 * screen by scrolling, and words that are cut off without a sign for it.
 */
export function outOfReach(places) {
  const name = (node) => `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}.${[...node.classList].slice(0, 2).join(".")} "${(node.getAttribute("aria-label") || node.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40)}"`;
  const shown = (node) => node.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && !node.closest("[inert],[aria-hidden=true]")
    && node.getBoundingClientRect().width > 1 && node.getBoundingClientRect().height > 1;
  // A person can scroll these. Boxes that only a program can scroll cut things off.
  const scrolls = (node) => {
    const { overflowX, overflowY } = getComputedStyle(node);
    return [/auto|scroll/.test(overflowX), /auto|scroll/.test(overflowY)];
  };
  const root = document.scrollingElement;
  // The window itself scrolls by what the page says, or else its body.
  const page = scrolls(document.documentElement).some(Boolean) || getComputedStyle(document.documentElement).overflowY !== "visible"
    ? getComputedStyle(document.documentElement) : getComputedStyle(document.body);
  const window = [!/hidden|clip/.test(page.overflowX), !/hidden|clip/.test(page.overflowY)];
  const fixed = [];
  const found = new Set();
  const words = [...document.body.querySelectorAll("p,h1,h2,h3,h4,li,dt,dd,label,span,strong,small,td,th,div")]
    .filter((node) => [...node.childNodes].some((child) => child.nodeType === 3 && child.data.trim().length > 1));
  for (const node of new Set([...document.querySelectorAll(places), ...words])) {
    if (!shown(node)) continue;
    fixed.length = 0;
    for (let up = node.parentElement; up; up = up.parentElement) {
      const [x, y] = up === root || up === document.body ? window : scrolls(up);
      if (!x || !y) fixed.push([up, up.scrollLeft, up.scrollTop, x, y]);
    }
    node.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
    for (const [up, left, top, x, y] of fixed) {
      if (!x && up.scrollLeft !== left) up.scrollLeft = left;
      if (!y && up.scrollTop !== top) up.scrollTop = top;
    }
    const box = node.getBoundingClientRect();
    // Of a long text the middle has to come; it scrolls on from there.
    const tall = box.height > innerHeight * 0.8;
    const wide = box.width > innerWidth;
    if ((!tall && (box.top < -1 || box.bottom > innerHeight + 1)) || box.left < -1 || (!wide && box.right > innerWidth + 1) || wide) {
      found.add(`off the screen: ${name(node)}`);
      continue;
    }
    let cut = "";
    for (let up = node.parentElement; up && up !== document.body; up = up.parentElement) {
      const style = getComputedStyle(up);
      if (style.position === "fixed") break;
      if (!/hidden|clip/.test(style.overflow + style.overflowX + style.overflowY)) continue;
      const frame = up.getBoundingClientRect();
      const [x, y] = scrolls(up);
      const dots = style.textOverflow === "ellipsis";
      if ((!y && !tall && (box.top < frame.top - 2 || box.bottom > frame.bottom + 2)) || (!x && !dots && (box.left < frame.left - 2 || box.right > frame.right + 2))) { cut = name(up); break; }
    }
    if (cut) { found.add(`cut off: ${name(node)} by ${cut}`); continue; }
    if (!node.matches(places)) continue;
    const met = document.elementFromPoint(Math.min(innerWidth - 1, box.left + box.width / 2), Math.min(innerHeight - 1, Math.max(0, box.top + box.height / 2)));
    if (met && !node.contains(met) && !met.contains(node) && !met.closest("label")?.contains(node) && getComputedStyle(node).pointerEvents !== "none") found.add(`covered: ${node.closest(".desk-panel") ? "in the panel: " : ""}${name(node)} by ${name(met)}`);
  }
  return [...found];
}

/**
 * Fingers and unsteady hands: places in which a press meets them in less than
 * `size` pixels. Links inside a sentence are as high as their line.
 * A look from the page does not go into a tree of its own (a shadow root):
 * `inside` is the selector of the element that holds the one to look at.
 */
export function smallTargets({ places, size, inside = "" }) {
  const tree = inside ? document.querySelector(inside).shadowRoot : document;
  const name = (node) => `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}.${[...node.classList].slice(0, 2).join(".")} "${(node.getAttribute("aria-label") || node.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40)}"`;
  const found = [];
  for (const node of tree.querySelectorAll(places)) {
    if (node.disabled || node.closest("[inert],[aria-hidden=true]") || !node.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
    const inText = node.matches("a,[role=link]") && getComputedStyle(node).display.startsWith("inline") && node.parentElement.textContent.trim().length > node.textContent.trim().length + 3;
    if (inText) continue;
    node.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
    // A press on the label of a box is a press on the box.
    const own = (met) => Boolean(met) && (node.contains(met) || met.closest("label")?.control === node || met.closest("label")?.contains(node));
    const { left, right, top, bottom } = (node.closest("label") || node).getBoundingClientRect();
    if (right - left < 1 || bottom - top < 1) continue;
    const x = (left + right) / 2, y = (top + bottom) / 2;
    if (!own(tree.elementFromPoint(x, y))) continue;
    const reach = (dx, dy) => { let far = 0; while (far < size && own(tree.elementFromPoint(x + dx * (far + 1), y + dy * (far + 1)))) far += 1; return far; };
    const wide = reach(-1, 0) + reach(1, 0) + 1, high = reach(0, -1) + reach(0, 1) + 1;
    // One pixel for the rounding at each edge.
    if (wide < size - 2 || high < size - 2) found.push(`${wide} x ${high}: ${name(node)}`);
  }
  return found;
}

/** What a screen reader gets wrong: no name, no role around, hidden but reachable, twice the same id. */
export function spokenFaults() {
  const name = (node) => `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}.${[...node.classList].slice(0, 2).join(".")}`;
  const found = [];
  const shown = (node) => node.checkVisibility({ visibilityProperty: true });
  if (!document.documentElement.lang) found.push("the page does not say its language");
  if (!document.title.trim()) found.push("the page has no title");
  for (const picture of document.querySelectorAll("img:not([alt])")) if (shown(picture) && !picture.closest("[aria-hidden=true]")) found.push(`a picture without words: ${name(picture)}`);
  for (const frame of document.querySelectorAll("iframe:not([title]),iframe[title='']")) if (shown(frame)) found.push(`a frame without a title: ${name(frame)}`);
  for (const node of document.querySelectorAll("[aria-hidden=true]")) {
    for (const inner of [node, ...node.querySelectorAll("a[href],button,input,select,textarea,[tabindex='0']")]) {
      if (inner.matches("a[href],button,input,select,textarea,[tabindex='0']") && inner.tabIndex >= 0 && !inner.disabled && !inner.closest("[inert]") && shown(inner)) found.push(`hidden, but Tab goes there: ${name(inner)}`);
    }
  }
  const PARENT = { tab: "tablist", option: "listbox,combobox", menuitem: "menu,menubar", menuitemradio: "menu,menubar", radio: "", row: "table,grid,treegrid,rowgroup" };
  for (const [role, parents] of Object.entries(PARENT)) {
    if (!parents) continue;
    for (const node of document.querySelectorAll(`[role=${role}]`)) {
      if (shown(node) && !node.closest(parents.split(",").map((parent) => `[role=${parent}]`).join(","))) found.push(`${role} outside of its ${parents}: ${name(node)}`);
    }
  }
  const ids = new Map();
  for (const node of document.querySelectorAll("[id]")) ids.set(node.id, (ids.get(node.id) || 0) + 1);
  for (const attribute of ["aria-labelledby", "aria-describedby", "aria-controls"]) {
    for (const node of document.querySelectorAll(`[${attribute}]`)) {
      for (const id of node.getAttribute(attribute).split(/\s+/).filter(Boolean)) {
        if (!ids.has(id) && attribute !== "aria-controls") found.push(`${attribute} names nothing: ${name(node)} ${id}`);
        if (ids.get(id) > 1) found.push(`${attribute} names two things: ${name(node)} ${id}`);
      }
    }
  }
  const levels = [...document.querySelectorAll("h1,h2,h3,h4,h5,h6")].filter(shown);
  if (levels.length && !document.querySelector("h1,h2")) found.push("the headings begin below the second level");
  if (!document.querySelector("main,[role=main],dialog[open],[role=dialog]") && document.body.dataset.homeGui === undefined) found.push("nothing says where the main part begins");
  return found;
}

/** What still moves for a person who asked for less motion. */
export function motions() {
  const own = (node) => `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}.${[...node.classList].slice(0, 2).join(".")}`;
  // One without a name of its own is found by what it stands in.
  const name = (node) => node.id || node.classList.length || !node.parentElement ? own(node) : `${own(node)} in ${own(node.parentElement)}`;
  const found = new Set();
  const long = (value) => value.split(",").some((part) => parseFloat(part) * (part.trim().endsWith("ms") ? 1 : 1000) > 50);
  // Words that only appear after a time move nothing.
  const rules = (list) => [...list].flatMap((rule) => [rule, ...(rule.cssRules && !(rule instanceof CSSKeyframesRule) ? rules(rule.cssRules) : [])]);
  const appear = new Set([...document.styleSheets].flatMap((sheet) => {
    try { return rules(sheet.cssRules); } catch { return []; } // one of another origin says nothing, so what it moves still counts
  }).filter((rule) => rule instanceof CSSKeyframesRule
    && [...rule.cssRules].every((frame) => [...frame.style].every((property) => property === "visibility"))).map((rule) => rule.name));
  const moves = (names) => names.split(",").some((one) => one.trim() !== "none" && !appear.has(one.trim()));
  for (const motion of document.getAnimations()) {
    const { duration, iterations } = motion.effect.getComputedTiming();
    if (motion.playState === "running" && duration > 50 && moves(motion.animationName || "another")) found.add(`moves${iterations === Infinity ? " without end" : ""}: ${name(motion.effect.target)}`);
  }
  for (const node of document.querySelectorAll("*")) {
    for (const part of [null, "::before", "::after"]) {
      const style = getComputedStyle(node, part);
      if (part && style.content === "none") continue;
      if ((moves(style.animationName) && long(style.animationDuration)) || long(style.transitionDuration)) found.add(`would move: ${name(node)}${part || ""}`);
      if (style.scrollBehavior === "smooth") found.add(`scrolls smoothly: ${name(node)}`);
    }
  }
  return [...found];
}

/**
 * Words that are paler than `least` : 1 against what lies behind them. Large
 * words (24 px, or 18.66 px in bold) need 3 : 1 where small ones need 4.5.
 * Words on a picture, which have a shadow of their own there, and what is
 * switched off are left out.
 */
export function paleWords(least) {
  const parse = (value) => {
    const rgb = /^rgba?\(([^)]+)\)$/.exec(value);
    if (rgb) {
      const [r, g, b, a = 1] = rgb[1].split(/[ ,/]+/).map(Number);
      return [r, g, b, a];
    }
    const mixed = /^color\(srgb ([-\d.e]+) ([-\d.e]+) ([-\d.e]+)(?: \/ ([\d.e-]+))?\)$/.exec(value);
    return mixed ? [mixed[1] * 255, mixed[2] * 255, mixed[3] * 255, Number(mixed[4] ?? 1)] : null;
  };
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat(1);
  const light = (colour) => [0.2126, 0.7152, 0.0722].reduce((sum, share, i) => {
    const part = colour[i] / 255;
    return sum + share * (part <= 0.03928 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4);
  }, 0);
  const found = [];
  // What the web browser paints where a page has no ground of its own.
  const canvas = getComputedStyle(document.documentElement).colorScheme.includes("dark") ? [18, 18, 18, 1] : [255, 255, 255, 1];
  for (const node of document.body.querySelectorAll("*")) {
    const own = [...node.childNodes].filter((child) => child.nodeType === 3).map((child) => child.data.trim()).join(" ").trim();
    if (own.length < 2 || node.closest("[aria-disabled=true],:disabled,[aria-hidden=true],[inert],option") || !node.checkVisibility({ visibilityProperty: true, opacityProperty: true })) continue;
    if (node.getBoundingClientRect().width < 2) continue;
    const style = getComputedStyle(node);
    if (style.textShadow !== "none") continue;
    const layers = [];
    let see = 1, picture = false;
    for (let at = node; at; at = at.parentElement) {
      const each = getComputedStyle(at);
      see *= Number(each.opacity);
      if (layers.at(-1)?.[3] === 1) continue;
      if (each.backgroundImage !== "none") picture = true;
      const colour = parse(each.backgroundColor);
      if (!colour) picture = true;
      else if (colour[3] > 0) layers.push(colour);
      if (picture) break;
    }
    const ink = parse(style.color);
    if (picture || !ink) continue;
    const ground = layers.reduceRight((under, top) => over(top, under), canvas);
    const [high, low] = [light(over([ink[0], ink[1], ink[2], ink[3] * see], ground)), light(ground)].sort((a, b) => b - a);
    const ratio = (high + 0.05) / (low + 0.05), size = parseFloat(style.fontSize);
    const large = size >= 24 || (size >= 18.66 && Number(style.fontWeight) >= 700);
    if (ratio < (large ? least / 1.5 : least)) found.push(`${ratio.toFixed(1)} : 1 "${own.replace(/\s+/g, " ").slice(0, 50)}" ${node.tagName.toLowerCase()}.${[...node.classList].slice(0, 2).join(".")}`);
  }
  return [...new Set(found)];
}

/**
 * A system that paints pages in its own few colours: what is chosen, on or
 * pressed and looks the same as what is not. Compares each such place with one
 * beside it that is of the same kind and in the other state.
 */
export function sameLooks() {
  const name = (node) => `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}.${[...node.classList].slice(0, 2).join(".")} "${(node.getAttribute("aria-label") || node.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40)}"`;
  // Such a system keeps how thin a ground was and changes its colour: thin or not, the plain colour of
  // the page on the page is nothing that can be seen. The same goes for an edge.
  const numbers = (value) => (value.match(/[\d.]+/g) || []).map(Number);
  const probe = document.body.appendChild(Object.assign(document.createElement("i"), { style: "position:absolute;background-color:Canvas" }));
  const canvas = numbers(getComputedStyle(probe).backgroundColor);
  probe.remove();
  const seen = (value) => { const [r, g, b, a = 1] = numbers(value); return [r, g, b].map((part, i) => Math.round(part * a + canvas[i] * (1 - a))).join(","); };
  const paint = (node) => { const { backgroundColor, color, borderTopColor, borderTopWidth } = getComputedStyle(node); return [seen(backgroundColor), seen(color), parseFloat(borderTopWidth) ? seen(borderTopColor) : ""].join(" "); };
  // A switch shows its state in a part of its own.
  const looks = (node) => (node.getAttribute("role") === "switch" ? [node, ...node.querySelectorAll("*")].map(paint).join() : paint(node));
  const shown = (node) => node.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && !node.closest("[inert],[aria-hidden=true]") && node.getBoundingClientRect().width > 1;
  const found = [];
  for (const state of ["aria-selected", "aria-current", "aria-pressed", "aria-checked"]) {
    const on = (node) => !["", "false", null].includes(node.getAttribute(state));
    for (const node of document.querySelectorAll(`[${state}]`)) {
      if (!on(node) || !shown(node) || node.matches("input")) continue;
      const kind = node.getAttribute("role"), first = node.classList[0] || "";
      const other = [...document.querySelectorAll(node.tagName)].find((each) => !on(each) && shown(each) && !each.disabled
        && each.getAttribute("role") === kind && (each.classList[0] || "") === first);
      if (other && looks(node) === looks(other)) found.push(`${state}: ${name(node)} looks like ${name(other)}`);
    }
  }
  return found;
}

/** The same system: buttons without an edge, a ground or a sign that shows where they are. */
export function edgeless() {
  const found = [];
  const ground = (node) => { for (let at = node.parentElement; at; at = at.parentElement) { const { backgroundColor } = getComputedStyle(at); if (!/, 0\)$|transparent/.test(backgroundColor)) return backgroundColor; } return ""; };
  for (const node of document.querySelectorAll("button,[role=button],[role=switch],select,input:not([type=checkbox],[type=radio],[type=hidden],[type=file],[type=range]),textarea")) {
    if (!node.checkVisibility({ opacityProperty: true, visibilityProperty: true }) || node.closest("[inert],[aria-hidden=true]") || node.getBoundingClientRect().width < 2) continue;
    // A bare field takes the edge of the frame around it.
    const framed = (at) => { const { borderTopWidth, borderTopStyle, outlineStyle } = getComputedStyle(at); return (parseFloat(borderTopWidth) > 0 && borderTopStyle !== "none") || outlineStyle !== "none"; };
    const own = getComputedStyle(node).backgroundColor;
    if (framed(node) || (!/, 0\)$|transparent/.test(own) && own !== ground(node))) continue;
    if (node.matches("input,textarea") && [node.parentElement, node.parentElement?.parentElement, node.parentElement?.parentElement?.parentElement, node.closest(".taskbar")].some((at) => at && framed(at))) continue;
    found.push(`${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}.${[...node.classList].slice(0, 2).join(".")} "${(node.getAttribute("aria-label") || node.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40)}"`);
  }
  return found;
}
