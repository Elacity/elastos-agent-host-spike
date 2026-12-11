// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant the presenting app holds, and that read is a blob: URL.
// Media uses a Home-owned sandbox with an allow-listed data image.

// What each panel last painted, and the picture URLs that paint showed.
const painted = new WeakMap();
const unavailableFrame = { nodes: [] };
let nextWidgetId = 0;

export function paintFrame(root, frame, readImage, press, authorized, submit, picker) {
  const doc = root.ownerDocument;
  const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
  const nodes = frame && Array.isArray(frame.nodes) ? frame.nodes : [];
  // The same document from the same app is not painted again, so focus and
  // a screen reader's place stay where they were.
  const revision = frame?.revision;
  const unavailable = frame === unavailableFrame;
  const seen = JSON.stringify([app, revision, nodes, unavailable]);
  const last = painted.get(root);
  if (last && last.seen === seen && (!last.authorized || last.authorized())) return;
  if (last) {
    for (const close of last.modals) close();
    for (const url of last.urls) forgetUrl(url);
  }
  const urls = [];
  const previous = last?.app === app && (!last.authorized || last.authorized()) ? last : null;
  const previousDrafts = previous?.drafts;
  // A failed read hides the panel but does not replace the app's document.
  const drafts = new Map(unavailable ? previousDrafts : null);
  if (unavailable) {
    for (const draft of drafts.values()) {
      draft.editor = null;
      draft.refresh = () => {};
    }
  }
  const focus = !unavailable && previousDrafts && Array.from(previousDrafts).find(([, draft]) =>
    draft.editor && draft.editor === doc.activeElement);
  const selection = focus && [doc.activeElement.selectionStart, doc.activeElement.selectionEnd];
  const paint = { seen, urls, authorized, app, drafts, modals: [], tabGroups: [] };
  painted.set(root, paint);
  if (app === "") root.removeAttribute("aria-labelledby");
  const target = app === "" ? root : openRegion(root, doc, app);
  const activeElement = doc.activeElement;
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
    picker: app && Number.isSafeInteger(revision) && revision > 0 && typeof picker === "function"
      ? (action, choice) => picker({ app, revision, action, choice })
      : null,
    drafts, previousDrafts, revision, modals: paint.modals,
    tabGroups: paint.tabGroups, previousTabs: previous?.tabGroups,
    activeElement, restoreTabFocus: null,
    current: () => painted.get(root) === paint && root.dataset.app === app && (!authorized || authorized()),
  };
  for (const block of nodes) {
    target.appendChild(paintBlock(doc, block, read));
  }
  read.restoreTabFocus?.focus({ preventScroll: true });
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
  if (kind === "media-surface") return paintMedia(doc, block, read);
  if (kind === "tabs") return paintTabs(doc, block, read);
  if (kind === "file-picker-intent") return paintPicker(doc, block, read);
  if (kind === "modal-confirm") return paintConfirm(doc, block, read);
  if (kind === "composer") return paintComposer(doc, block, read);
  if (kind === "button") {
    const button = spans(doc.createElement("button"), block.spans, doc);
    button.type = "button";
    const status = statusLine(doc);
    const control = pressControl(block, read, status);
    button.disabled = control.locked;
    button.onclick = async () => {
      if (button.disabled || !read.current()) return;
      button.disabled = true;
      await control.send();
      button.disabled = control.locked;
    };
    const wrapper = box(doc.createElement("div"));
    wrapper.appendChild(button);
    wrapper.appendChild(status);
    return wrapper;
  }
  return spans(doc.createElement("p"), [], doc);
}

// The same revision and action gate applies to each declared press control.
function pressControl(control, read, status) {
  let retryable = false;
  let locked = control.disabled !== false || !read.press || typeof control.action !== "string";
  return {
    get locked() { return locked; },
    get retryable() { return retryable; },
    async send() {
      if (locked || !read.current()) return;
      locked = true;
      retryable = false;
      status.textContent = "";
      try {
        await read.press(control.action);
      } catch (error) {
        if (!read.current()) return;
        locked = !!error?.status && error.status !== 503;
        retryable = !locked;
        status.textContent = locked
          ? "This action is no longer available."
          : "Home could not confirm this action. Try again.";
      }
    },
  };
}

function statusLine(doc) {
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  return status;
}

function paintTabs(doc, block, read) {
  const wrap = box(doc.createElement("div"));
  const list = box(doc.createElement("div"));
  list.setAttribute("role", "tablist");
  list.setAttribute("aria-label", "Tabs");
  list.style.display = "flex";
  list.style.flexWrap = "wrap";
  list.style.gap = "0.25rem";
  wrap.appendChild(list);
  const id = "home-frame-tabs-" + ++nextWidgetId;
  const status = statusLine(doc);
  const items = Array.isArray(block.tabs) ? block.tabs : [];
  const key = JSON.stringify(items.map(({ spans, action }) => [spans, action]));
  const prior = read.previousTabs?.[read.tabGroups.length];
  const previous = prior?.key === key ? prior : null;
  const group = { key, selected: previous?.selected ?? 0, tabs: [] };
  read.tabGroups.push(group);
  const tabs = group.tabs = items.map((item, index) => {
    const tab = spans(doc.createElement("button"), item.spans, doc);
    const panel = spans(doc.createElement("div"), item.content, doc);
    const control = pressControl(item, read, status);
    tab.type = "button";
    tab.id = id + "-tab-" + index;
    panel.id = id + "-panel-" + index;
    tab.setAttribute("role", "tab");
    tab.setAttribute("aria-controls", panel.id);
    panel.setAttribute("role", "tabpanel");
    panel.setAttribute("aria-labelledby", tab.id);
    panel.tabIndex = 0;
    const select = () => {
      const selected = group.selected === index;
      tab.tabIndex = selected ? 0 : -1;
      tab.setAttribute("aria-selected", String(selected));
      tab.style.textDecoration = selected ? "underline" : "";
      panel.hidden = !selected;
    };
    tab.onclick = () => activate(index, true);
    tab.onkeydown = (event) => {
      if (event.altKey || event.ctrlKey || event.metaKey) return;
      const direction = doc.defaultView?.getComputedStyle(list).direction === "rtl" ? -1 : 1;
      const step = event.key === "ArrowRight" ? direction : event.key === "ArrowLeft" ? -direction : 0;
      const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
        : step ? (index + step + tabs.length) % tabs.length : -1;
      if (next < 0) return;
      event.preventDefault();
      return activate(next);
    };
    select();
    list.appendChild(tab);
    wrap.appendChild(panel);
    if (read.activeElement && previous?.tabs[index]?.tab === read.activeElement) read.restoreTabFocus = tab;
    if (read.activeElement && previous?.tabs[index]?.panel === read.activeElement) read.restoreTabFocus = panel;
    return { tab, panel, select, control };
  });
  wrap.appendChild(status);
  function activate(index, retry = false) {
    if (!read.current()) return;
    tabs[index].tab.focus();
    if (index === group.selected) return retry && tabs[index].control.retryable ? tabs[index].control.send() : undefined;
    group.selected = index;
    for (const entry of tabs) entry.select();
    return tabs[index].control.send();
  }
  return wrap;
}

function paintConfirm(doc, block, read) {
  const wrap = box(doc.createElement("div"));
  const opener = spans(doc.createElement("button"), block.spans, doc);
  const dialog = box(doc.createElement("dialog"));
  const content = box(doc.createElement("div"));
  const prompt = spans(doc.createElement("p"), block.prompt, doc);
  const status = statusLine(doc);
  const control = pressControl(block, read, status);
  prompt.id = "home-frame-confirm-" + ++nextWidgetId;
  dialog.setAttribute("aria-labelledby", prompt.id);
  dialog.style.padding = "0";
  content.style.padding = "1rem";
  opener.type = "button";
  opener.disabled = control.locked;
  opener.setAttribute("aria-haspopup", "dialog");
  const cancel = box(doc.createElement("button"));
  const confirm = box(doc.createElement("button"));
  cancel.type = confirm.type = "button";
  cancel.textContent = "Cancel";
  confirm.textContent = "Confirm";
  content.appendChild(prompt);
  content.appendChild(cancel);
  content.appendChild(confirm);
  dialog.appendChild(content);
  wrap.appendChild(opener);
  wrap.appendChild(dialog);
  wrap.appendChild(status);
  const close = () => {
    if (!dialog.open) return;
    dialog.close();
    if (read.current()) opener.focus();
  };
  read.modals.push(close);
  let outside = false;
  opener.onclick = () => {
    if (!read.current() || control.locked || dialog.open) return;
    outside = false;
    dialog.showModal();
    cancel.focus();
  };
  cancel.onclick = close;
  dialog.oncancel = (event) => {
    event.preventDefault();
    close();
  };
  dialog.onpointerdown = (event) => { outside = event.target === dialog; };
  dialog.onclick = (event) => {
    if (outside && event.target === dialog) close();
    outside = false;
  };
  confirm.onclick = async () => {
    if (!dialog.open) return;
    close();
    const pending = control.send();
    opener.setAttribute("aria-disabled", "true");
    await pending;
    opener.setAttribute("aria-disabled", String(control.locked));
  };
  return wrap;
}

function paintPicker(doc, block, read) {
  const wrap = box(doc.createElement("div"));
  const opener = spans(doc.createElement("button"), block.spans, doc);
  const dialog = box(doc.createElement("dialog"));
  const title = doc.createElement("h3");
  const files = box(doc.createElement("div"));
  const status = statusLine(doc);
  const feedback = statusLine(doc);
  const button = (label) => {
    const node = box(doc.createElement("button"));
    node.type = "button";
    node.textContent = label;
    return node;
  };
  const cancel = button("Cancel");
  const back = button("Up one folder");
  const retry = button("Reload folder");
  const more = button("More files");
  title.id = "home-frame-picker-" + ++nextWidgetId;
  dialog.setAttribute("aria-labelledby", title.id);
  dialog.style.maxWidth = "min(32rem, 90vw)";
  dialog.style.maxHeight = "85vh";
  title.textContent = "Choose one file";
  opener.type = "button";
  opener.disabled = block.disabled !== false || !read.picker || typeof block.action !== "string";
  opener.setAttribute("aria-haspopup", "dialog");
  for (const node of [title, cancel, back, retry, status, files, more]) dialog.appendChild(node);
  for (const node of [opener, dialog, feedback]) wrap.appendChild(node);
  let directory = "";
  let offset = 0;
  let view = 0;
  let answering = false;
  const close = () => {
    view += 1;
    if (dialog.open) dialog.close();
    if (read.current()) opener.focus();
  };
  read.modals.push(close);
  const send = (choice) => read.picker(block.action, choice);
  async function answer(choice) {
    if (answering || !dialog.open || !read.current()) return;
    answering = true;
    status.textContent = "Sending your choice…";
    try {
      await send(choice);
      if (!read.current()) return;
      opener.setAttribute("aria-disabled", "true");
      close();
    } catch (error) {
      if (!read.current()) return;
      if (error.status === 409 && /app cannot read this file|selected file is not available|capability store is busy/.test(error.message)) {
        status.textContent = "Home could not share this file. Choose another file or cancel.";
        answering = false;
      } else {
        opener.setAttribute("aria-disabled", "true");
        feedback.textContent = "Home could not confirm your choice. Open the app again to retry.";
        close();
      }
    }
  }
  async function browse(folder, start = 0) {
    if (!dialog.open || !read.current() || answering) return;
    const turn = ++view;
    directory = folder;
    offset = start;
    back.disabled = !directory;
    retry.hidden = more.hidden = true;
    files.replaceChildren();
    status.textContent = "Loading files…";
    try {
      const choice = { kind: "browse" };
      if (directory) choice.directory = directory;
      if (start) choice.start = start;
      const { entries, next } = await send(choice);
      if (turn !== view || !dialog.open || !read.current() || answering) return;
      more.hidden = !Number.isSafeInteger(next);
      more.onclick = () => browse(directory, next);
      status.textContent = entries.length ? "" : "This page has no files.";
      for (const entry of entries) {
        const row = doc.createElement("div");
        const item = button(entry.directory ? "Open folder " + entry.name : entry.name);
        item.onclick = () => turn === view && (entry.directory
          ? browse(entry.uri) : answer({ kind: "selected", uri: entry.uri }));
        row.appendChild(item);
        files.appendChild(row);
      }
    } catch {
      if (turn !== view || !dialog.open || !read.current() || answering) return;
      status.textContent = "Home could not load files in this folder.";
      retry.hidden = false;
    }
  }
  opener.onclick = () => {
    if (!read.current() || opener.disabled || answering || dialog.open) return;
    dialog.showModal();
    cancel.focus();
    return browse("");
  };
  back.onclick = () => browse(directory.split("/").slice(0, -1).join("/"));
  retry.onclick = () => browse(directory, offset);
  cancel.onclick = () => answer({ kind: "cancelled" });
  dialog.oncancel = (event) => {
    event.preventDefault();
    return cancel.onclick();
  };
  return wrap;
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

const mediaTypes = new Set(["image/png", "image/jpeg", "image/webp"]);
const maxMediaEncoded = 16 * 1024;
function paintMedia(doc, block, read) {
  const alt = typeof block.alt === "string" ? block.alt : "";
  const { mime, bytes } = block;
  if (!read.app || !mediaTypes.has(mime) || typeof bytes !== "string"
    || !bytes.length || bytes.length > maxMediaEncoded || bytes.length % 4 !== 0
    || !/^[A-Za-z0-9+/]+={0,2}$/.test(bytes) || /\s/.test(bytes)) {
    const place = box(doc.createElement("p"));
    place.textContent = alt;
    return place;
  }
  const surface = box(doc.createElement("iframe"));
  surface.title = alt || "App media";
  surface.setAttribute("sandbox", "");
  // Only fixed MIME strings and base64 enter this Home-owned document.
  surface.srcdoc = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:">`
    + `<img alt="" src="data:${mime};base64,${bytes}">`;
  return surface;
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
  let watch = null;
  const watching = (app, epoch) => watch?.app === app && watch.epoch === epoch;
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
    const epoch = root.dataset?.frameEpoch;
    const after = watching(app, epoch) ? watch.revision : undefined;
    const authorized = options.checkAuthority?.();
    try {
      const frame = await Promise.race([
        Promise.resolve(readFrame(controller ? controller.signal : undefined, after)),
        new Promise((_, reject) => {
          timer = scheduleDeadline(() => {
            if (controller) controller.abort();
            reject(new Error("deadline"));
          }, deadlineMs);
        }),
      ]);
      failures = 0;
      const current = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
      if (current !== app || root.dataset?.frameEpoch !== epoch) return;
      if (authorized && !authorized()) {
        if (after !== undefined) paintFrame(root, unavailableFrame);
        watch = null;
        return;
      }
      paintFrame(root, frame, options.readImage, options.press, authorized, options.submit, options.picker);
      watch = frame?.nodes?.some((node) => node?.kind === "media-surface" && node.bytes)
        && Number.isSafeInteger(frame.revision) ? { app, epoch, revision: frame.revision } : null;
    } catch {
      failures += 1;
      if ((after !== undefined || failures >= 2) && root.dataset?.frameEpoch === epoch) {
        paintFrame(root, unavailableFrame, options.readImage, undefined, authorized);
      }
      watch = null;
    } finally {
      clearDeadline(timer);
      busy = false;
      if (watching(app, epoch) && options.watchMedia) scheduleDeadline(tick, 0);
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
