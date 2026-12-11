// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant the presenting app holds, and that read is a blob: URL.
// Nothing here builds a script, a link, or a byte URL.

// What each panel last painted, and the picture URLs that paint showed.
const painted = new WeakMap();

export function paintFrame(root, frame, readImage, press, authorized) {
  const doc = root.ownerDocument;
  const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
  const nodes = frame && Array.isArray(frame.nodes) ? frame.nodes : [];
  // The same document from the same app is not painted again, so focus and
  // a screen reader's place stay where they were.
  const revision = frame?.revision;
  const seen = JSON.stringify([app, revision, nodes]);
  const last = painted.get(root);
  if (last && last.seen === seen && (!last.authorized || last.authorized())) return;
  if (last) for (const url of last.urls) forgetUrl(url);
  const urls = [];
  const paint = { seen, urls, authorized };
  painted.set(root, paint);
  if (app === "") root.removeAttribute("aria-labelledby");
  const target = app === "" ? root : openRegion(root, doc, app);
  target.replaceChildren();
  box(target);
  if (target !== root) box(root);
  // Inside a named region the app's headings start below Home's own h2.
  const read = {
    readImage, app, urls, shift: app === "" ? 0 : 2,
    press: app && Number.isSafeInteger(revision) && revision > 0 && typeof press === "function"
      ? (action) => press({ app, revision, action })
      : null,
    current: () => painted.get(root) === paint && root.dataset.app === app && (!authorized || authorized()),
  };
  for (const block of nodes) {
    target.appendChild(paintBlock(doc, block, read));
  }
  if (nodes.length === 0) root.setAttribute("hidden", "");
  else root.removeAttribute("hidden");
}

function forgetUrl(url) {
  if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
    URL.revokeObjectURL(url);
  }
}

// The region stays. A poll replaces the document, not the heading, and
// aria-live stays off so the panel is not read again every tick.
function openRegion(root, doc, app) {
  root.setAttribute("role", "region");
  root.setAttribute("aria-live", "off");
  let heading = null;
  let body = null;
  for (const child of root.children) {
    if (child.dataset && child.dataset.framePart === "heading") heading = child;
    if (child.dataset && child.dataset.framePart === "body") body = child;
  }
  if (!heading || !body) {
    root.replaceChildren();
    heading = box(doc.createElement("h2"));
    heading.dataset.framePart = "heading";
    body = box(doc.createElement("div"));
    body.dataset.framePart = "body";
    root.appendChild(heading);
    root.appendChild(body);
  }
  if (heading.textContent !== app) heading.textContent = app;
  if (!heading.id) heading.id = (root.id || "home-v2-frame") + "-name";
  root.setAttribute("aria-labelledby", heading.id);
  return body;
}

// The renderer keeps the existing Bus v2 list and text limits. Table
// columns have a separate display limit so a row stays easy to scan.
const MAX_ROWS = 32;
const MAX_COLUMNS = 8;
const MAX_LIST_ITEMS = 32;
const MAX_LIST_BLOCKS = 32;
const MAX_SPANS = 64;
const MAX_TEXT_BYTES = 1000;

function paintBlock(doc, block, read, depth = 1) {
  const kind = block && typeof block.kind === "string" ? block.kind : "";
  if (kind === "heading") {
    const level = Number(block.level);
    const tag = level >= 1 && level <= 6 ? "h" + Math.min(6, level + read.shift) : "p";
    return spans(doc.createElement(tag), block.spans, doc);
  }
  if (kind === "paragraph") return spans(doc.createElement("p"), block.spans, doc);
  if (kind === "code") {
    const pre = box(doc.createElement("pre"));
    const code = box(doc.createElement("code"));
    code.textContent = String(block.text == null ? "" : block.text);
    pre.appendChild(code);
    return pre;
  }
  if (kind === "quote") {
    const quote = box(doc.createElement("blockquote"));
    const paragraphs = Array.isArray(block.paragraphs) ? block.paragraphs : [];
    for (const paragraph of paragraphs) {
      quote.appendChild(spans(doc.createElement("p"), paragraph, doc));
    }
    return quote;
  }
  if (kind === "list") return paintList(doc, block, read, depth);
  if (kind === "table") return paintTable(doc, block);
  if (kind === "card") return paintCard(doc, block, read);
  if (kind === "status_badge") return paintStatusBadge(doc, block);
  if (kind === "rule") return box(doc.createElement("hr"));
  if (kind === "image") return paintImage(doc, block, read);
  if (kind === "button") {
    const button = spans(doc.createElement("button"), block.spans, doc);
    button.type = "button";
    button.disabled = block.disabled !== false || !read.press || typeof block.action !== "string";
    const status = doc.createElement("span");
    status.setAttribute("role", "status");
    button.onclick = async () => {
      if (button.disabled || !read.current()) return;
      button.disabled = true;
      status.textContent = "";
      try {
        await read.press(block.action);
      } catch (error) {
        if (!read.current()) return;
        // A lost reply is ambiguous. A manual retry uses the same revision
        // and action, so the Runtime can refuse a press it already delivered.
        const retry = !error?.status || error.status === 503;
        button.disabled = !retry;
        status.textContent = retry
          ? "Home could not confirm this action. Try again."
          : "This action is no longer available.";
      }
    };
    const wrapper = box(doc.createElement("div"));
    wrapper.appendChild(button);
    wrapper.appendChild(status);
    return wrapper;
  }
  return spans(doc.createElement("p"), [], doc);
}

function displayLimits() {
  let shortened = false;
  return {
    take(values, limit) {
      if (!Array.isArray(values)) return [];
      if (values.length > limit) shortened = true;
      return values.slice(0, limit);
    },
    text(value) {
      if (typeof value !== "string") return "";
      if (value.length <= MAX_TEXT_BYTES / 3) return value;
      let bytes = 0;
      let end = 0;
      for (const char of value) {
        const cp = char.codePointAt(0);
        bytes += cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
        if (bytes > MAX_TEXT_BYTES) {
          shortened = true;
          return value.slice(0, end);
        }
        end += char.length;
      }
      return value;
    },
    finish(doc, element, container = box(doc.createElement("div"))) {
      if (!shortened) return element;
      if (container !== element) container.appendChild(element);
      const note = box(doc.createElement("p"));
      note.textContent = "Some content was shortened.";
      container.appendChild(note);
      return container;
    },
  };
}

function paintList(doc, block, read, depth) {
  const limits = displayLimits();
  const list = box(doc.createElement(block.ordered === true ? "ol" : "ul"));
  let blocksLeft = MAX_LIST_BLOCKS;
  let spansLeft = MAX_SPANS;
  for (const item of limits.take(block.items, MAX_LIST_ITEMS)) {
    const line = box(doc.createElement("li"));
    if (item && Array.isArray(item.blocks)) {
      const nested = limits.take(item.blocks, depth < 2 ? blocksLeft : 0);
      blocksLeft -= nested.length;
      for (const entry of nested) line.appendChild(paintBlock(doc, entry, read, depth + 1));
    } else {
      const inline = limits.take(item && item.spans, spansLeft);
      spansLeft -= inline.length;
      spans(line, inline, doc, limits.text);
    }
    list.appendChild(line);
  }
  return limits.finish(doc, list);
}

function displayText(doc, tag, value, limits) {
  const element = box(doc.createElement(tag));
  element.textContent = limits.text(value);
  return element;
}

function paintTable(doc, block) {
  const limits = displayLimits();
  const headers = limits.take(block.headers, MAX_COLUMNS);
  const region = box(doc.createElement("div"));
  region.style.overflowX = "auto";
  region.setAttribute("tabindex", "0");
  region.setAttribute("role", "region");
  region.setAttribute("aria-label", "Table (scroll if needed)");
  const table = box(doc.createElement("table"));
  table.style.maxWidth = "none";
  table.style.width = "100%";
  table.style.minWidth = `${headers.length * 6}rem`;
  table.style.tableLayout = "fixed";
  table.style.borderCollapse = "collapse";
  region.appendChild(table);

  function cell(tag, value) {
    const element = displayText(doc, tag, value, limits);
    element.style.padding = "0.35rem";
    element.style.textAlign = "start";
    element.style.verticalAlign = "top";
    element.style.borderBlockEnd = "1px solid currentColor";
    return element;
  }

  const head = doc.createElement("thead");
  const headingRow = doc.createElement("tr");
  for (const header of headers) {
    const heading = cell("th", header);
    heading.setAttribute("scope", "col");
    headingRow.appendChild(heading);
  }
  head.appendChild(headingRow);
  table.appendChild(head);
  const body = doc.createElement("tbody");
  for (const row of limits.take(block.rows, MAX_ROWS)) {
    const line = doc.createElement("tr");
    const values = limits.take(row, headers.length);
    for (let i = 0; i < headers.length; i += 1) {
      line.appendChild(cell("td", values[i]));
    }
    body.appendChild(line);
  }
  table.appendChild(body);
  return limits.finish(doc, region, region);
}

function paintCard(doc, block, read) {
  const limits = displayLimits();
  const card = box(doc.createElement("article"));
  card.style.border = "1px solid currentColor";
  card.style.borderRadius = "0.5rem";
  card.style.padding = "0.75rem";
  card.appendChild(displayText(doc, read.shift ? "h3" : "h2", block.title, limits));
  card.appendChild(displayText(doc, "p", block.body, limits));
  return limits.finish(doc, card, card);
}

function paintStatusBadge(doc, block) {
  const limits = displayLimits();
  const badge = box(doc.createElement("div"));
  const label = displayText(doc, "span", block.label, limits);
  const state = displayText(doc, "strong", block.state, limits);
  state.style.border = "1px solid currentColor";
  state.style.borderRadius = "0.5rem";
  state.style.paddingInline = "0.35em";
  badge.appendChild(label);
  state.style.marginInlineStart = "0.35em";
  badge.appendChild(state);
  return limits.finish(doc, badge, badge);
}

function paintImage(doc, block, read) {
  const resource = String(block.resource == null ? "" : block.resource);
  const alt = String(block.alt == null ? "" : block.alt).trim();
  const name = alt !== "" ? alt : resource;
  // No app means the read cannot be bound to that app's grant book.
  const shown =
    block.empty === true || read.app === "" || typeof read.readImage !== "function"
      ? null
      : read.readImage(read.app, resource);
  // Only a blob: URL the reader made is a picture. Anything else is the name.
  if (typeof shown !== "string" || !shown.startsWith("blob:")) {
    const place = box(doc.createElement("p"));
    place.textContent = name;
    return place;
  }
  read.urls.push(shown);
  const image = box(doc.createElement("img"));
  image.alt = name;
  image.src = shown;
  return image;
}

function spans(el, list, doc, format = (value) => String(value ?? "")) {
  box(el);
  const spans = Array.isArray(list) ? list : [];
  for (const span of spans) {
    const style = span && span.style;
    const tag = style === "strong" ? "strong" : style === "emphasis" ? "em" : style === "code" ? "code" : "span";
    const node = box(doc.createElement(tag));
    node.textContent = format(span && span.text);
    el.appendChild(node);
  }
  return el;
}

function box(el) {
  el.dir = "auto";
  el.style.maxWidth = "100%";
  el.style.overflowWrap = "anywhere";
  return el;
}

export function startHomeFrame(root, readFrame, intervalMs = 2000, options = {}) {
  const schedulePoll = options.setInterval || setInterval;
  const scheduleDeadline = options.setTimeout || setTimeout;
  const clearDeadline = options.clearTimeout || clearTimeout;
  const deadlineMs = options.deadlineMs == null ? 1500 : options.deadlineMs;
  let failures = 0;
  let busy = false;
  const hidden = () => {
    if (typeof options.hidden === "function") return options.hidden();
    return typeof document !== "undefined" && document.hidden;
  };
  const tick = async () => {
    if (hidden() || busy) return;
    busy = true;
    const controller = typeof AbortController === "undefined" ? null : new AbortController();
    let timer = 0;
    // The frame answers the app this tick asked about. A switch to another
    // app while the read is in flight drops the late answer, so its blocks
    // and its picture reads stay under the app that started them.
    const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
    const authorized = options.checkAuthority?.();
    try {
      const frame = await Promise.race([
        Promise.resolve(readFrame(controller ? controller.signal : undefined)),
        new Promise((_, reject) => {
          timer = scheduleDeadline(() => {
            if (controller) controller.abort();
            reject(new Error("deadline"));
          }, deadlineMs);
        }),
      ]);
      failures = 0;
      const current = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
      if (current !== app || (authorized && !authorized())) return;
      paintFrame(root, frame, options.readImage, options.press, authorized);
    } catch {
      failures += 1;
      if (failures >= 2) paintFrame(root, { nodes: [] }, options.readImage);
    } finally {
      clearDeadline(timer);
      busy = false;
    }
  };
  tick();
  const poll = schedulePoll(tick, intervalMs);
  if (typeof document !== "undefined" && typeof options.hidden !== "function") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) tick();
    });
  }
  return poll;
}
