// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant the presenting app holds, and that read is a blob: URL.
// Nothing here builds a script, a link, or a byte URL.

// What each panel last painted, and the picture URLs that paint showed.
const painted = new WeakMap();

export function paintFrame(root, frame, readImage, press, authorized, submit, change) {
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
  const drafts = new Map();
  const previousDrafts = last?.app === app && (!last.authorized || last.authorized())
    ? last.drafts : null;
  const focus = previousDrafts && Array.from(previousDrafts).find(([, draft]) =>
    draft.editor === doc.activeElement);
  const selection = focus && [doc.activeElement.selectionStart, doc.activeElement.selectionEnd];
  const paint = { seen, urls, authorized, app, drafts };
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
    submit: app && Number.isSafeInteger(revision) && revision > 0 && typeof submit === "function"
      ? (action, text) => submit({ app, revision, action, text })
      : null,
    change: app && Number.isSafeInteger(revision) && revision > 0 && typeof change === "function"
      ? (action, value) => change({ app, revision, action, value })
      : null,
    drafts, previousDrafts, revision,
    current: () => painted.get(root) === paint && root.dataset.app === app && (!authorized || authorized()),
  };
  for (const block of nodes) {
    target.appendChild(paintBlock(doc, block, read));
  }
  const editor = focus && drafts.get(focus[0])?.editor;
  if (editor && !editor.disabled) {
    editor.focus({ preventScroll: true });
    editor.setSelectionRange(...selection);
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

function paintBlock(doc, block, read) {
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
  if (kind === "list") {
    const list = box(doc.createElement(block.ordered === true ? "ol" : "ul"));
    const items = Array.isArray(block.items) ? block.items : [];
    for (const item of items) {
      const line = box(doc.createElement("li"));
      if (item && Array.isArray(item.blocks)) {
        for (const nested of item.blocks) line.appendChild(paintBlock(doc, nested, read));
      } else {
        spans(line, item && item.spans, doc);
      }
      list.appendChild(line);
    }
    return list;
  }
  if (kind === "rule") return box(doc.createElement("hr"));
  if (kind === "image") return paintImage(doc, block, read);
  if (kind === "toggle" || kind === "select") return paintChoice(doc, block, read);
  if (kind === "composer") return paintComposer(doc, block, read);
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

function paintChoice(doc, block, read) {
  const toggle = block.kind === "toggle";
  const wrapper = box(doc.createElement("div"));
  const label = spans(doc.createElement("label"), block.spans, doc);
  const control = box(doc.createElement(toggle ? "input" : "select"));
  if (toggle) {
    control.type = "checkbox";
    control.checked = block.checked;
  } else {
    for (const id of block.options) {
      const option = doc.createElement("option");
      option.value = id;
      option.textContent = id;
      control.appendChild(option);
    }
    control.value = block.selected;
  }
  control.disabled = block.disabled !== false || !read.change || typeof block.action !== "string";
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  label.appendChild(control);
  wrapper.appendChild(label);
  wrapper.appendChild(status);
  // Native controls emit one change for keyboard and pointer. The Runtime
  // accepts one event per action and revision, even if a reply is lost.
  control.onchange = async () => {
    if (control.disabled || !read.current()) return;
    const value = toggle ? control.checked : control.value;
    control.disabled = true;
    status.textContent = "";
    try {
      await read.change(block.action, value);
    } catch (error) {
      if (!read.current()) return;
      if (toggle) control.checked = block.checked;
      else control.value = block.selected;
      const retry = !error?.status || error.status === 503;
      control.disabled = !retry;
      status.textContent = retry
        ? "Home could not confirm this change. Try again."
        : "This control is no longer available.";
    }
  };
  return wrapper;
}

const maxSubmitBytes = 1000;

function paintComposer(doc, block, read) {
  const action = block.action;
  const draft = read.previousDrafts?.get(action) ?? { text: "", pending: false };
  read.drafts.set(action, draft);
  const form = box(doc.createElement("form"));
  const label = spans(doc.createElement("label"), block.spans, doc);
  const editor = box(doc.createElement("textarea"));
  editor.maxLength = maxSubmitBytes;
  editor.value = draft.text;
  label.appendChild(editor);
  form.appendChild(label);
  const button = box(doc.createElement("button"));
  button.type = "submit";
  button.textContent = "Send";
  form.appendChild(button);
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  form.appendChild(status);
  const available = block.disabled === false && read.submit && typeof action === "string";
  const refresh = () => {
    editor.disabled = !available;
    editor.readOnly = draft.pending;
    button.disabled = !available || draft.pending || draft.sent === read.revision;
    editor.value = draft.text;
    status.textContent = draft.message || "";
  };
  draft.refresh = refresh;
  draft.editor = editor;
  refresh();
  editor.oninput = () => {
    if (read.current() && !draft.pending) {
      draft.text = editor.value;
      draft.message = "";
      status.textContent = "";
    }
  };
  form.onsubmit = async (event) => {
    event.preventDefault();
    if (button.disabled || !read.current()) return;
    const text = editor.value;
    if (new TextEncoder().encode(text).length > maxSubmitBytes) {
      draft.message = "Use at most 1,000 UTF-8 bytes.";
      refresh();
      return;
    }
    draft.text = text;
    draft.pending = true;
    draft.message = "";
    refresh();
    try {
      await read.submit(action, text);
      draft.sent = read.revision;
      draft.text = "";
    } catch {
      draft.message = "Home could not confirm the send. Your draft is still here.";
    } finally {
      draft.pending = false;
      draft.refresh();
    }
  };
  editor.onkeydown = (event) => {
    if (event.key !== "Enter" || event.shiftKey || event.isComposing || event.keyCode === 229) return;
    if (event.repeat) event.preventDefault();
    else return form.onsubmit(event);
  };
  return form;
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
      paintFrame(root, frame, options.readImage, options.press, authorized, options.submit, options.change);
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
