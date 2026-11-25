// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant this owner already holds. Nothing here builds a script,
// a link, or a byte URL.

export function paintFrame(root, frame, readImage) {
  const doc = root.ownerDocument;
  const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
  const target = app === "" ? root : openRegion(root, doc, app);
  target.replaceChildren();
  box(target);
  if (target !== root) box(root);
  const nodes = frame && Array.isArray(frame.nodes) ? frame.nodes : [];
  for (const block of nodes) {
    target.appendChild(paintBlock(doc, block, readImage, app));
  }
  if (nodes.length === 0) root.setAttribute("hidden", "");
  else root.removeAttribute("hidden");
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

function paintBlock(doc, block, readImage, app) {
  const kind = block && typeof block.kind === "string" ? block.kind : "";
  if (kind === "heading") {
    const level = Number(block.level);
    const tag = level >= 1 && level <= 6 ? "h" + level : "p";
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
  if (kind === "list") {
    const list = box(doc.createElement(block.ordered === true ? "ol" : "ul"));
    const items = Array.isArray(block.items) ? block.items : [];
    for (const item of items) {
      const line = box(doc.createElement("li"));
      if (item && Array.isArray(item.blocks)) {
        for (const nested of item.blocks) line.appendChild(paintBlock(doc, nested, readImage, app));
      } else {
        spans(line, item && item.spans, doc);
      }
      list.appendChild(line);
    }
    return list;
  }
  if (kind === "rule") return box(doc.createElement("hr"));
  if (kind === "image") return paintImage(doc, block, readImage, app);
  return spans(doc.createElement("p"), [], doc);
}

function paintImage(doc, block, readImage, app) {
  const resource = String(block.resource == null ? "" : block.resource);
  const alt = String(block.alt == null ? "" : block.alt);
  const name = alt !== "" ? alt : resource;
  // No app means the read cannot be bound to that app's grant book.
  if (block.empty === true || app === "" || typeof readImage !== "function") {
    const place = box(doc.createElement("p"));
    place.textContent = name;
    return place;
  }
  const shown = readImage(String(app), resource);
  if (!shown) {
    const place = box(doc.createElement("p"));
    place.textContent = name;
    return place;
  }
  const image = box(doc.createElement("img"));
  image.alt = name;
  image.src = String(shown);
  return image;
}

function spans(el, list, doc) {
  box(el);
  const spans = Array.isArray(list) ? list : [];
  for (const span of spans) {
    const style = span && span.style;
    const tag = style === "strong" ? "strong" : style === "emphasis" ? "em" : style === "code" ? "code" : "span";
    const node = box(doc.createElement(tag));
    node.textContent = String(span && span.text != null ? span.text : "");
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
    try {
      const frame = await Promise.race([
        Promise.resolve(readFrame(controller ? controller.signal : undefined)),
        new Promise((_, reject) => {
          timer = setTimeout(() => {
            if (controller) controller.abort();
            reject(new Error("deadline"));
          }, deadlineMs);
        }),
      ]);
      failures = 0;
      paintFrame(root, frame);
    } catch {
      failures += 1;
      if (failures >= 2) paintFrame(root, { nodes: [] });
    } finally {
      clearTimeout(timer);
      busy = false;
    }
  };
  tick();
  const poll = setInterval(tick, intervalMs);
  if (typeof document !== "undefined" && typeof options.hidden !== "function") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) tick();
    });
  }
  return poll;
}
