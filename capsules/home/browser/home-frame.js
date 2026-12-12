// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant the presenting app holds, and that read is a blob: URL.
// Nothing here builds a script, a link, or a byte URL.

// What each panel last painted, its press revision, and its picture URLs.
const painted = new WeakMap();
const unavailableFrame = { nodes: [] };

export function paintFrame(root, frame, readImage, press, authorized, submit, change) {
  const doc = root.ownerDocument;
  const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
  const nodes = frame && Array.isArray(frame.nodes) ? frame.nodes : [];
  const revision =
    frame && Number.isSafeInteger(frame.revision) && frame.revision >= 0
      ? frame.revision
      : 0;
  // The same document from the same app is not painted again, so focus and
  // a screen reader's place stay where they were. All controls use the
  // current revision. Only the same app and sign-in can reuse a draft.
  const unavailable = frame === unavailableFrame;
  const seen = JSON.stringify([app, nodes, unavailable]);
  const last = painted.get(root);
  const signedIn = typeof authorized !== "function" || authorized();
  const sameSession = last && last.app === app && signedIn &&
    (typeof last.authorized !== "function" || last.authorized());
  if (sameSession && last.seen === seen) {
    const revisionChanged = last.revision !== revision;
    const submitChanged = last.submit !== submit;
    const changeChanged = last.change !== change;
    last.revision = revision;
    last.press = press;
    last.submit = submit;
    last.change = change;
    last.authorized = authorized;
    if (revisionChanged) reenableConfirmedButtons(last);
    if (revisionChanged || changeChanged) refreshChoices(last.items);
    if (revisionChanged || submitChanged) {
      for (const draft of last.drafts.values()) draft.refresh();
    }
    if (nodes.length === 0) root.setAttribute("hidden", "");
    else root.removeAttribute("hidden");
    return;
  }
  if ((last && last.app !== app) || app === "") clearStatus(root, doc);
  const activeEl = doc && doc.activeElement ? doc.activeElement : null;
  const drafts = sameSession ? last.drafts : new Map();
  const focusedDraft = activeEl && Array.from(drafts.values()).find(draft => draft.editor === activeEl);
  const selection = focusedDraft && [activeEl.selectionStart, activeEl.selectionEnd];
  const activeClose = Boolean(
    activeEl &&
      activeEl.dataset &&
      activeEl.dataset.framePart === "close" &&
      containsNode(root, activeEl),
  );
  const hadNodes = Boolean(
    last && last.app === app && Array.isArray(last.items) && last.items.length > 0,
  );
  const activeAction =
    activeEl &&
    activeEl.dataset &&
    typeof activeEl.dataset.action === "string" &&
    containsNode(root, activeEl)
      ? activeEl.dataset.action
      : null;
  if (app === "") root.removeAttribute("aria-labelledby");
  const target = app === "" ? root : openRegion(root, doc, app);
  const canReuse = Boolean(
    sameSession &&
      last.target === target &&
      last.readImage === readImage &&
      Array.isArray(last.items),
  );
  const reused = new Set();
  const nextItems = [];
  const urls = [];
  // Inside a named region the app's headings start below Home's own h2.
  const shift = app === "" ? 0 : 2;
  for (let i = 0; i < nodes.length; i += 1) {
    const block = nodes[i];
    const key = JSON.stringify(block);
    const oldItem = canReuse && i < last.items.length ? last.items[i] : null;
    if (oldItem && oldItem.key === key && target.children[i] === oldItem.el) {
      reused.add(oldItem);
      nextItems.push(oldItem);
      for (const url of oldItem.urls) urls.push(url);
    } else {
      const blockUrls = [];
      const choices = [];
      const read = { readImage, app, urls: blockUrls, shift, root, drafts, choices };
      const el = paintBlock(doc, block, read);
      nextItems.push({ key, el, urls: blockUrls, choices });
      for (const url of blockUrls) urls.push(url);
    }
  }
  if (last) {
    if (Array.isArray(last.items)) {
      for (const oldItem of last.items) {
        if (!reused.has(oldItem)) {
          for (const url of oldItem.urls) forgetUrl(url);
        }
      }
    } else if (Array.isArray(last.urls)) {
      for (const url of last.urls) forgetUrl(url);
    }
  }
  painted.set(root, {
    seen,
    app,
    revision,
    press,
    submit,
    change,
    drafts,
    authorized,
    readImage,
    target,
    items: nextItems,
    urls,
  });
  box(target);
  if (target !== root) box(root);
  // Home's Close control is not part of the document. A paint keeps it.
  const chrome = target === root ? takeFrameClose(target) : [];
  if (
    canReuse &&
    typeof target.insertBefore === "function" &&
    typeof target.removeChild === "function"
  ) {
    for (let i = 0; i < nextItems.length; i += 1) {
      const desired = nextItems[i].el;
      const current = target.children[i];
      if (current === desired) continue;
      if (current) {
        target.insertBefore(desired, current);
        target.removeChild(current);
      } else {
        target.appendChild(desired);
      }
    }
    while (target.children.length > nextItems.length) {
      target.removeChild(target.children[target.children.length - 1]);
    }
  } else {
    target.replaceChildren();
    for (const item of nextItems) {
      target.appendChild(item.el);
    }
  }
  restoreFrameClose(target, chrome);
  refreshChoices(nextItems);
  for (const [action, draft] of drafts) {
    if (unavailable) {
      // A failed read hides the panel but does not replace the app's document.
      draft.editor = null;
      draft.refresh = () => {};
    } else if (!containsNode(target, draft.editor)) {
      drafts.delete(action);
    } else {
      draft.refresh();
      if (draft === focusedDraft && draft.editor !== activeEl && !draft.editor.disabled) {
        draft.editor.focus({ preventScroll: true });
        draft.editor.setSelectionRange(...selection);
      }
    }
  }
  if (nodes.length === 0) root.setAttribute("hidden", "");
  else root.removeAttribute("hidden");
  if (activeAction !== null) {
    const nowActive = doc && doc.activeElement ? doc.activeElement : null;
    const stillFocused =
      nowActive &&
      containsNode(root, nowActive) &&
      nowActive.dataset &&
      nowActive.dataset.action === activeAction &&
      nowActive.disabled !== true;
    if (!stillFocused) {
      const match = findActionButton(target, activeAction);
      if (match && match.disabled !== true && typeof match.focus === "function") {
        match.focus({ preventScroll: true });
      }
    }
  } else if (nodes.length > 0) {
    // An empty poll hides the frame, and the first region detaches Close.
    // Either drop happens before this paint; put Close back when it had the
    // frame, or when this is the first document and focus is still in it.
    const nowActive = doc && doc.activeElement ? doc.activeElement : null;
    const focusStillHere =
      nowActive == null ||
      nowActive === doc.body ||
      nowActive === doc.documentElement ||
      containsNode(root, nowActive);
    if (activeClose || (!hadNodes && focusStillHere)) {
      const close = frameCloseButton(root);
      if (close && close.disabled !== true && typeof close.focus === "function") {
        close.focus({ preventScroll: true });
      }
    }
  }
}

function buttonStillShown(state, button) {
  return Array.isArray(state.items) && state.items.some((item) => item.el === button);
}

function reenableConfirmedButtons(state) {
  if (!state || !Array.isArray(state.items)) return;
  for (const item of state.items) {
    const el = item.el;
    if (!el || !el.dataset || el.dataset.blockDisabled === "true") continue;
    const tag = String(el.tagName || el.tag || "").toLowerCase();
    if (tag !== "button") continue;
    el.disabled = false;
  }
}

function ensureButtonStatus(button, doc) {
  if (button.pressStatus) return button.pressStatus;
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  button.pressStatus = status;
  if (typeof button.appendChild === "function") button.appendChild(status);
  return status;
}

function containsNode(ancestor, node) {
  if (!ancestor || !node) return false;
  if (typeof ancestor.contains === "function") return ancestor.contains(node);
  if (ancestor === node) return true;
  if (Array.isArray(ancestor.children)) {
    for (const child of ancestor.children) {
      if (containsNode(child, node)) return true;
    }
  }
  return false;
}

function findActionButton(node, action) {
  if (!node || !node.children) return null;
  for (const child of node.children) {
    const tag = String(child.tagName || child.tag || "").toLowerCase();
    if (tag === "button" && child.dataset && child.dataset.action === action) {
      return child;
    }
    const nested = findActionButton(child, action);
    if (nested) return nested;
  }
  return null;
}

function statusNode(root, doc, explicit) {
  if (explicit) return explicit;
  if (!doc || typeof doc.getElementById !== "function") return null;
  const id =
    typeof root.getAttribute === "function"
      ? root.getAttribute("aria-describedby")
      : root["aria-describedby"];
  return doc.getElementById(id || "home-v2-frame-status");
}

function clearStatus(root, doc, explicit) {
  const el = statusNode(root, doc, explicit);
  if (el) el.textContent = "";
}

function forgetUrl(url) {
  if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
    URL.revokeObjectURL(url);
  }
}

// The region stays. A poll replaces the document, not the heading, and
// aria-live stays off so the panel is not read again every tick.
function frameCloseButton(root) {
  if (!root || !root.children) return null;
  for (const child of root.children) {
    if (child && child.dataset && child.dataset.framePart === "close") return child;
  }
  return null;
}

function takeFrameClose(root) {
  const kept = [];
  if (!root || !root.children) return kept;
  for (const child of Array.from(root.children)) {
    if (!child || !child.dataset || child.dataset.framePart !== "close") continue;
    kept.push(child);
    if (typeof root.removeChild === "function") root.removeChild(child);
  }
  return kept;
}

function restoreFrameClose(root, kept) {
  if (!root || !kept || kept.length === 0) return;
  for (let i = kept.length - 1; i >= 0; i -= 1) {
    const node = kept[i];
    const first = root.children && root.children[0];
    if (first && typeof root.insertBefore === "function") root.insertBefore(node, first);
    else if (typeof root.appendChild === "function") root.appendChild(node);
  }
}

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
    const chrome = takeFrameClose(root);
    root.replaceChildren();
    heading = box(doc.createElement("h2"));
    heading.dataset.framePart = "heading";
    body = box(doc.createElement("div"));
    body.dataset.framePart = "body";
    root.appendChild(heading);
    root.appendChild(body);
    restoreFrameClose(root, chrome);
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
  if (kind === "toggle" || kind === "select") return paintChoice(doc, block, read);
  if (kind === "composer") return paintComposer(doc, block, read);
  if (kind === "button") {
    const button = spans(doc.createElement("button"), block.spans, doc);
    button.type = "button";
    button.setAttribute("type", "button");
    button.dataset.action = String(block.action == null ? "" : block.action);
    button.dataset.blockDisabled = block.disabled === true ? "true" : "false";
    button.disabled = block.disabled === true;
    const onPress = async () => {
      if (button.disabled) return;
      const state = painted.get(read.root);
      if (!state || !buttonStillShown(state, button)) return;
      if (typeof state.authorized === "function" && !state.authorized()) return;
      if (typeof state.press !== "function") return;
      // A second click before the answer must not send another press.
      button.disabled = true;
      if (button.pressStatus) button.pressStatus.textContent = "";
      try {
        const result = await state.press({
          app: state.app,
          revision: state.revision,
          action: button.dataset.action,
        });
        const latest = painted.get(read.root);
        if (!latest || !buttonStillShown(latest, button)) return;
        if (typeof latest.authorized === "function" && !latest.authorized()) return;
        // The frame handler owns a 204 or a 409 and leaves the button usable.
        // A press that only confirms delivery stays disabled until a new revision.
        if (result && result.handled) {
          button.disabled = button.dataset.blockDisabled === "true";
          return;
        }
        button.disabled = true;
      } catch (error) {
        const latest = painted.get(read.root);
        if (!latest || !buttonStillShown(latest, button)) return;
        // A lost reply is ambiguous. A manual retry uses the same revision
        // and action, so the Runtime can refuse a press it already delivered.
        const retry = !error || error.status == null || error.status === 503;
        button.disabled = !retry || button.dataset.blockDisabled === "true";
        const status = ensureButtonStatus(button, doc);
        status.textContent = retry
          ? "Home could not confirm this action. Try again."
          : "This action is no longer available.";
      }
    };
    if (typeof button.addEventListener === "function") {
      button.addEventListener("click", onPress);
    }
    return button;
  }
  return spans(doc.createElement("p"), [], doc);
}

function refreshChoices(items) {
  for (const item of items) {
    for (const refresh of item.choices) refresh();
  }
}

function paintChoice(doc, block, { root, choices }) {
  const toggle = block.kind === "toggle";
  const wrapper = box(doc.createElement("div"));
  const label = spans(doc.createElement("label"), block.spans, doc);
  const control = box(doc.createElement(toggle ? "input" : "select"));
  if (toggle) {
    control.type = "checkbox";
  } else {
    for (const id of block.options) {
      const option = doc.createElement("option");
      option.value = id;
      option.textContent = id;
      control.appendChild(option);
    }
  }
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  label.appendChild(control);
  wrapper.appendChild(label);
  wrapper.appendChild(status);
  const current = () => {
    const state = painted.get(root);
    return state && state.app && root.dataset.app === state.app &&
      containsNode(state.target, control) && (!state.authorized || state.authorized())
      ? state : null;
  };
  const restore = () => {
    if (toggle) control.checked = block.checked;
    else control.value = block.selected;
  };
  let shownRevision;
  let sent = false;
  choices.push(() => {
    const state = current();
    if (state && shownRevision !== state.revision) {
      shownRevision = state.revision;
      sent = false;
      restore();
      status.textContent = "";
    }
    control.disabled = sent || block.disabled !== false || typeof block.action !== "string" ||
      !state || !state.revision || typeof state.change !== "function";
  });
  // Native controls emit one change for keyboard and pointer. The Runtime
  // accepts one event per action and revision, even if a reply is lost.
  control.onchange = async () => {
    const state = current();
    if (control.disabled || !state) return;
    const value = toggle ? control.checked : control.value;
    if (toggle ? typeof value !== "boolean" : !block.options.includes(value)) {
      restore();
      return;
    }
    const { app, revision, change } = state;
    sent = true;
    control.disabled = true;
    status.textContent = "";
    try {
      await change({ app, revision, action: block.action, value });
    } catch (error) {
      const latest = current();
      if (latest?.revision !== revision) return;
      restore();
      const retry = !error?.status || error.status === 503;
      sent = !retry;
      control.disabled = sent || typeof latest.change !== "function";
      status.textContent = retry
        ? "Home could not confirm this change. Try again."
        : "This control is no longer available.";
    }
  };
  return wrapper;
}

const maxSubmitBytes = 1000;

function paintComposer(doc, block, { root, drafts }) {
  const action = block.action;
  const draft = drafts.get(action) ?? { text: "", pending: false };
  drafts.set(action, draft);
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
  const current = () => {
    const state = painted.get(root);
    return state && state.drafts.get(action) === draft && draft.editor === editor &&
      state.app && root.dataset.app === state.app && (!state.authorized || state.authorized())
      ? state : null;
  };
  const refresh = () => {
    const state = current();
    const available = block.disabled === false && typeof action === "string" &&
      state && state.revision > 0 && typeof state.submit === "function";
    editor.disabled = !available;
    editor.readOnly = draft.pending;
    button.disabled = !available || draft.pending || draft.sent === state.revision;
    if (editor.value !== draft.text) editor.value = draft.text;
    status.textContent = draft.message || "";
  };
  draft.refresh = refresh;
  draft.editor = editor;
  editor.oninput = () => {
    if (current() && !draft.pending) {
      draft.text = editor.value;
      draft.message = "";
      status.textContent = "";
    }
  };
  form.onsubmit = async (event) => {
    event.preventDefault();
    const state = current();
    if (button.disabled || !state) return;
    const { app, revision, submit } = state;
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
      await submit({ app, revision, action, text });
      draft.sent = revision;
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
  let again = false;
  let lastApp = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
  const hidden = () => {
    if (typeof options.hidden === "function") return options.hidden();
    return typeof document !== "undefined" && document.hidden;
  };
  const setStatus = (message) => {
    const el = statusNode(root, root && root.ownerDocument, options.status);
    if (el) el.textContent = message;
  };
  const repoll = () => {
    if (hidden()) return;
    if (busy) {
      again = true;
      return;
    }
    tick();
  };
  const handlePress =
    typeof options.press === "function"
      ? async (payload) => {
          const currentApp = () =>
            root.dataset && root.dataset.app ? String(root.dataset.app) : "";
          const handled = { handled: true };
          if (!payload || !payload.app || currentApp() !== payload.app) return handled;
          try {
            const answer = await Promise.resolve(options.press(payload));
            if (currentApp() !== payload.app) return handled;
            const status =
              answer && typeof answer.status === "number"
                ? answer.status
                : answer && answer.ok
                  ? 204
                  : 0;
            const rawText =
              answer && typeof answer.text === "function"
                ? await answer.text().catch(() => "")
                : answer && typeof answer.text === "string"
                  ? answer.text
                  : "";
            const text = rawText.trim();
            if (status === 204 || (answer && answer.ok)) {
              setStatus("");
              repoll();
              return handled;
            }
            if (status === 409) {
              const lower = text.toLowerCase();
              if (lower.includes("revision")) {
                setStatus("This document changed; it will refresh.");
                repoll();
                return handled;
              }
              if (lower.includes("already pressed")) {
                setStatus("That button was already pressed.");
                return handled;
              }
            }
            setStatus(text || "Could not complete that action. Try again.");
          } catch {
            if (currentApp() !== payload.app) return handled;
            setStatus("Could not reach Home. Try again.");
          }
          return handled;
        }
      : undefined;
  const tick = async () => {
    if (hidden() || busy) return;
    busy = true;
    const controller = typeof AbortController === "undefined" ? null : new AbortController();
    let timer = 0;
    // The frame answers the app this tick asked about. A switch to another
    // app while the read is in flight drops the late answer, so its blocks
    // and its picture reads stay under the app that started them.
    const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
    if (app !== lastApp) {
      lastApp = app;
      setStatus("");
    }
    const authorized =
      typeof options.checkAuthority === "function" ? options.checkAuthority() : undefined;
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
      if (current !== app || (typeof authorized === "function" && !authorized())) return;
      paintFrame(root, frame, options.readImage, handlePress, authorized, options.submit, options.change);
    } catch {
      failures += 1;
      if (failures >= 2) {
        paintFrame(root, unavailableFrame, options.readImage, handlePress, authorized);
      }
    } finally {
      clearDeadline(timer);
      busy = false;
      if (again && !hidden()) {
        again = false;
        tick();
      }
    }
  };
  if (typeof options.onRefresh === "function") options.onRefresh(repoll);
  tick();
  const poll = schedulePoll(tick, intervalMs);
  if (typeof document !== "undefined" && typeof options.hidden !== "function") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) tick();
    });
  }
  return poll;
}
