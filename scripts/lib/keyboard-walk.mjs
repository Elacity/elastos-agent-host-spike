// Walks a page with real keys, as a person does who has no mouse: Tab from the
// first place to the last, Shift+Tab back, and arrows inside a list, a menu or
// a group of choices. It follows the keyboard into frames.
//
// The walk itself judges nothing. `faults` says what a person would meet:
//   lost      the keyboard stands nowhere, though the page has places to go
//   trap      the same few places come again and again
//   unnamed   a screen reader has no name for this place
//   unseen    the place is not on the screen, or something lies on top of it
//   no mark   nothing on the screen changes when the keyboard comes here
//   missed    something can be pressed with a mouse, and no key leads there

/** In the page: what can be pressed or written into, by what the page says about itself. */
const PLACES = [
  "a[href]", "area[href]", "button", "input:not([type=hidden])", "select", "textarea", "summary", "iframe",
  "audio[controls]", "video[controls]", "[contenteditable='']", "[contenteditable=true]", "[tabindex]",
  ...["button", "link", "checkbox", "radio", "switch", "tab", "option", "menuitem", "menuitemradio", "menuitemcheckbox",
    "slider", "spinbutton", "textbox", "searchbox", "combobox", "treeitem", "gridcell"].map((role) => `[role=${role}]`),
].join(",");

/** Groups that take one Tab and are walked with arrows. */
const GROUPS = "[role=radiogroup],[role=listbox],[role=tablist],[role=menu],[role=menubar],[role=toolbar],[role=grid],[role=tree],[role=slider]";

function readPlace(node, known) {
  const walk = (window.keyboardWalk ||= { ids: new WeakMap(), last: 0 });
  if (!walk.ids.has(node)) walk.ids.set(node, (walk.last += 1));
  const { left, top, right, bottom, width, height } = node.getBoundingClientRect();
  const style = getComputedStyle(node);
  // A picture-less field (a file field, a check box) shows itself through its label or the part after it.
  const seen = (rect) => rect.width > 1 && rect.height > 1 && rect.right > 0 && rect.bottom > 0 && rect.left < innerWidth && rect.top < innerHeight;
  const stands = (part) => {
    const box = part.getBoundingClientRect();
    if (!seen(box)) return false;
    const x = [box.left + box.width / 2, box.left + Math.min(8, box.width / 2), box.right - Math.min(8, box.width / 2)];
    const y = [box.top + box.height / 2, box.top + Math.min(6, box.height / 2), box.bottom - Math.min(6, box.height / 2)];
    return x.some((at) => y.some((down) => {
      if (at < 0 || down < 0 || at >= innerWidth || down >= innerHeight) return false;
      const met = node.getRootNode().elementFromPoint(at, down);
      return Boolean(met) && (part.contains(met) || met.contains(part) || Boolean(met.closest("label")?.contains(part)));
    }));
  };
  const parts = [node, ...(node.labels || []), node.closest("label"), node.nextElementSibling].filter(Boolean);
  const shown = parts.find(stands);
  const group = node.closest(known.groups);
  return {
    id: walk.ids.get(node), tag: node.tagName.toLowerCase(), group: group && group !== node ? group.getAttribute("role") : "",
    what: `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}${typeof node.className === "string" && node.className ? `.${node.className.trim().split(/\s+/).slice(0, 2).join(".")}` : ""}`,
    within: ((around) => around?.dataset.windowId || around?.dataset.target || around?.id || around?.getAttribute("aria-label") || "")(
      node.parentElement?.closest("[data-window-id],[data-target],[id],[aria-label]")),
    text: (node.getAttribute("aria-label") || node.textContent || node.value || "").trim().replace(/\s+/g, " ").slice(0, 50),
    onScreen: Boolean(shown) && style.visibility !== "hidden", width: right - left || width, height: bottom - top || height,
    // The part that can be seen, for the picture of the mark: the frame of a bare field carries it.
    box: (() => {
      let marked = node;
      const ring = (part) => { const { outlineStyle, outlineWidth } = getComputedStyle(part); return outlineStyle !== "none" && parseFloat(outlineWidth) > 0; };
      while (marked && !ring(marked)) marked = marked.parentElement;
      const b = (marked && marked !== node ? marked : shown || node).getBoundingClientRect();
      return { x: b.left, y: b.top, width: b.width, height: b.height };
    })(),
  };
}

/** Waits until nothing moves any more that comes to an end: a page that is still opening has no lasting places. */
export async function still(page) {
  for (const frame of page.frames()) {
    await frame.waitForFunction(() => document.getAnimations().every((motion) =>
      motion.playState !== "running" || motion.effect.getComputedTiming().iterations === Infinity)).catch((error) => { if (!frame.isDetached()) throw error; });
  }
}

/** The frame and the element that have the keyboard, or null when it stands on no element. */
export async function keyboardAt(page) {
  let frame = page.mainFrame();
  for (;;) {
    const handle = await frame.evaluateHandle(() => {
      let at = document.activeElement;
      while (at?.shadowRoot?.activeElement) at = at.shadowRoot.activeElement;
      return at === document.body || at === document.documentElement ? null : at;
    });
    const node = handle.asElement();
    if (!node) return null;
    const inner = await node.contentFrame();
    if (!inner) return { frame, node };
    if (!await inner.evaluate(() => document.activeElement && document.activeElement !== document.body).catch(() => false)) return { frame, node };
    frame = inner;
  }
}

/** Role and name of the place that has the keyboard, as a screen reader gets them. */
async function spoken({ frame }) {
  const tree = await frame.locator(":focus").last().ariaSnapshot({ timeout: 2000 }).catch(() => "");
  const line = tree.split("\n")[0] || "";
  const [, role = "", name = ""] = /^- '?([a-z]+)(?: "((?:[^"\\]|\\.)*)")?/.exec(line) || [];
  return { role, name: name || (/^- '?[a-z]+(?: \[[^\]]*\])*'?: (.+)$/.exec(line)?.[1] ?? "") };
}

async function stop(page, tries = 3) {
  const at = await keyboardAt(page);
  if (!at) return null;
  const place = await at.node.evaluate(readPlace, { groups: GROUPS });
  // Where the frame of this place stands on the whole page.
  const own = await at.node.boundingBox();
  const inFrame = await at.node.evaluate((node) => { const { left, top } = node.getBoundingClientRect(); return { left, top }; });
  const shift = own ? { x: own.x - inFrame.left, y: own.y - inFrame.top } : { x: 0, y: 0 };
  const said = await spoken(at);
  // The page drew the place anew while it was being read: read the new one.
  if (tries > 0 && !await at.node.evaluate((node) => node.isConnected)) return stop(page, tries - 1);
  return { ...place, ...said, frame: at.frame, node: at.node, url: new URL(at.frame.url(), "http://none").pathname,
    box: { ...place.box, x: place.box.x + shift.x, y: place.box.y + shift.y } };
}

const key = (place) => `${place.url} ${place.id}`;
/** What a place is, whichever element stands for it after the page drew it anew. */
const sign = (place) => `${place.url} ${place.within} ${place.what.replace(/\.(is-)?(active|open|selected|hover)\b/g, "")} ${place.name || place.text}`;
/** Round once: the first place again, or the first three in their order on new elements. */
const round = (places, next) => {
  if (key(next) === key(places[0])) return true;
  const last = [...places.slice(-2), next];
  return places.length > 5 && last.every((place, index) => sign(place) === sign(places[index]));
};

async function picture(page, { box }) {
  const size = page.viewportSize();
  const clip = { x: Math.max(0, Math.floor(box.x - 6)), y: Math.max(0, Math.floor(box.y - 6)) };
  clip.width = Math.min(size.width, Math.ceil(box.x + box.width + 6)) - clip.x;
  clip.height = Math.min(size.height, Math.ceil(box.y + box.height + 6)) - clip.y;
  if (clip.width < 4 || clip.height < 4) return null;
  return page.screenshot({ clip, caret: "hide" });
}

/**
 * Presses `press` until the keyboard comes back to where it began, leaves the
 * page, or `limit` is reached. `marks` also photographs each place with and
 * without the keyboard. `inside(place)` ends the walk at the first place outside.
 */
export async function walk(page, { press = "Tab", limit = 250, marks = false, inside = () => true, from } = {}) {
  const places = [];
  let ended = "limit", nowhere = 0, before = null;
  if (from) await from.focus();
  for (let step = 0; step < limit; step += 1) {
    await page.keyboard.press(press);
    // From one frame into another the keyboard needs a moment: ask once more.
    let place = await stop(page);
    if (!place) {
      await still(page);
      place = await stop(page);
    }
    // A window that lay behind another one comes in front a moment after the keyboard has gone into it.
    if (place && !place.onScreen) {
      await page.waitForTimeout(150);
      place = await stop(page) || place;
    }
    if (marks && before) {
      // The place just left, photographed again without the keyboard.
      const box = await before.node.boundingBox().catch(() => null);
      const moved = !box || Math.abs(box.x - before.at.x) > 0.5 || Math.abs(box.y - before.at.y) > 0.5;
      if (!moved) before.without = await picture(page, before);
    }
    if (!place) {
      nowhere += 1;
      before = null;
      if (nowhere > 2) { ended = "lost"; break; }
      continue;
    }
    if (!inside(place)) { ended = "outside"; break; }
    if (places.length && round(places, place)) {
      if (key(place) !== key(places[0])) places.splice(-2);
      ended = "round";
      break;
    }
    if (places.slice(-6).some((past) => key(past) === key(place))) {
      place.again = true;
      if (places.filter(({ again }) => again).length > 6) { ended = "trap"; break; }
    }
    if (marks) {
      place.at = await place.node.boundingBox() || { x: 0, y: 0 };
      place.with = await picture(page, place);
      before = place;
    }
    places.push(place);
  }
  return { places, ended };
}

/** What the mouse can use on `frame` right now and the walk did not meet. */
export async function missed(frame, places) {
  const own = places.filter((place) => place.frame === frame);
  return frame.evaluate(({ selector, groups, ids, signs }) => {
    const walk = (window.keyboardWalk ||= { ids: new WeakMap(), last: 0 });
    const text = (node) => (node.getAttribute("aria-label") || node.textContent || node.value || "").trim().replace(/\s+/g, " ").slice(0, 50);
    const been = (node) => {
      if (ids.includes(walk.ids.get(node))) return true;
      // Drawn anew since the walk: as many like it were met as there are now.
      const like = signs.filter(({ tag, words }) => tag === node.tagName && words === text(node)).length;
      return like > 0 && like >= [...document.querySelectorAll(node.tagName)].filter((other) => text(other) === text(node)).length;
    };
    const usable = (node) => {
      if (node.disabled || node.getAttribute("aria-disabled") === "true" || node.closest("[inert],[aria-hidden=true]") || !node.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
      const { left, top, width, height } = node.getBoundingClientRect();
      if (width < 2 || height < 2) return false;
      const met = document.elementFromPoint(left + width / 2, top + height / 2);
      // Off the screen counts: a person can scroll there. Covered does not.
      return !met || node.contains(met) || met.contains(node);
    };
    const name = (node) => `${node.tagName.toLowerCase()}${node.id ? `#${node.id}` : ""}${typeof node.className === "string" && node.className ? `.${node.className.trim().split(/\s+/).slice(0, 2).join(".")}` : ""} "${(node.getAttribute("aria-label") || node.textContent || "").trim().replace(/\s+/g, " ").slice(0, 40)}"`;
    const all = [...document.querySelectorAll(selector)].filter(usable);
    const lost = [];
    for (const node of all) {
      if (been(node) || node.tagName === "IFRAME") continue;
      // One of a group is enough: arrows lead to the others.
      const group = node.closest(groups);
      if (group && (been(group) || [...group.querySelectorAll(selector)].some(been))) continue;
      if (node.type === "radio" && [...document.querySelectorAll("input[type=radio]")].some((other) => other.name === node.name && been(other))) continue;
      // A place that only a program focuses, such as a heading or a panel.
      if (node.getAttribute("tabindex") === "-1" && !node.matches("a[href],button,input,select,textarea,[role=button],[role=link]")) continue;
      // Its own label or row does the same and was met.
      if (node.getAttribute("tabindex") === "-1" && node.parentElement?.closest(selector) && been(node.parentElement.closest(selector))) continue;
      lost.push(name(node));
    }
    // What shows a hand to the mouse and is nothing for the keyboard.
    for (const node of document.body.querySelectorAll("*")) {
      const hand = getComputedStyle(node).cursor === "pointer" && (!node.parentElement || getComputedStyle(node.parentElement).cursor !== "pointer");
      if (!hand || node.closest(selector) || node.closest("label") || node.querySelector(selector) || !usable(node)) continue;
      lost.push(`only a mouse: ${name(node)}`);
    }
    return lost;
  }, { selector: PLACES, groups: GROUPS, ids: own.map(({ id }) => id), signs: own.map(({ tag, text }) => ({ tag: tag.toUpperCase(), words: text })) });
}

/** Walks a group with arrows and gives the names it met, in order. */
export async function arrows(page, press, limit = 80) {
  const names = [];
  const first = await stop(page);
  let place = first;
  for (let step = 0; step < limit && place; step += 1) {
    const option = await place.frame.evaluate(() => {
      const at = document.activeElement;
      const chosen = at?.getAttribute("aria-activedescendant");
      return chosen ? document.getElementById(chosen)?.textContent.trim() : null;
    });
    const name = option ?? (place.name || place.text);
    if (names.length && name === names[0]) break;
    if (names.at(-1) === name) break;
    names.push(name);
    await page.keyboard.press(press);
    place = await stop(page);
  }
  return names;
}

/** How much of a picture changes when the keyboard comes: pixels, and pixels with 3 : 1 against before. */
export async function measureMarks(browser, places) {
  const pairs = places.filter((place) => place.with && place.without);
  if (!pairs.length) return;
  const page = await browser.newPage();
  for (const place of pairs) {
    place.mark = await page.evaluate(async ([a, b]) => {
      const read = async (base64) => {
        const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${base64}`)).blob());
        const canvas = new OffscreenCanvas(image.width, image.height);
        const pen = canvas.getContext("2d");
        pen.drawImage(image, 0, 0);
        return pen.getImageData(0, 0, image.width, image.height).data;
      };
      const [one, two] = await Promise.all([read(a), read(b)]);
      const light = (data, i) => [0.2126, 0.7152, 0.0722].reduce((sum, share, c) => {
        const part = data[i + c] / 255;
        return sum + share * (part <= 0.03928 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4);
      }, 0);
      let changed = 0, clear = 0;
      for (let i = 0; i < Math.min(one.length, two.length); i += 4) {
        if (Math.abs(one[i] - two[i]) + Math.abs(one[i + 1] - two[i + 1]) + Math.abs(one[i + 2] - two[i + 2]) < 12) continue;
        changed += 1;
        const [high, low] = [light(one, i), light(two, i)].sort((x, y) => y - x);
        if ((high + 0.05) / (low + 0.05) >= 3) clear += 1;
      }
      return { changed, clear };
    }, [place.with.toString("base64"), place.without.toString("base64")]);
    place.with = place.without = undefined;
  }
  await page.close();
}

/** One line for each thing that would stop or lose a person. */
export function faults({ places, ended }) {
  const found = [];
  const say = (what, place) => found.push(`${what}: ${place.what} "${place.name || place.text}"`);
  if (ended === "trap" || ended === "lost" || ended === "limit") found.push(`${ended}: after ${places.length} places, last ${places.slice(-3).map(({ what }) => what).join(", ")}`);
  for (const place of places) {
    if (place.tag !== "iframe" && !place.name) say("unnamed", place);
    if (!place.onScreen) say("unseen", place);
    if (place.mark && place.tag !== "iframe") {
      const around = place.box.width + place.box.height;
      if (place.mark.clear < Math.min(around, 120) / 2) say(`no mark (${place.mark.changed} changed, ${place.mark.clear} clear)`, place);
    }
  }
  return found;
}
