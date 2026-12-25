// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant the presenting app holds, and that read is a blob: URL.
// Media uses a Home-owned sandbox with an allow-listed data image.

// What each panel last painted, its press revision, and its picture URLs.
const painted = new WeakMap();
const unavailableFrame = { nodes: [] };
let nextWidgetId = 0;

export function paintFrame(root, frame, readImage, press, authorized, submit, change, picker, copy, draw) {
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
  const seen = JSON.stringify([
    app,
    nodes,
    unavailable,
    typeof picker === "function",
    typeof change === "function",
    typeof copy === "function",
    typeof draw === "function",
  ]);
  const last = painted.get(root);
  const signedIn = typeof authorized !== "function" || authorized();
  const sameSession = last && last.app === app && signedIn &&
    (typeof last.authorized !== "function" || last.authorized());
  if (sameSession && last.seen === seen) {
    const revisionChanged = last.revision !== revision;
    const submitChanged = last.submit !== submit;
    const changeChanged = last.change !== change;
    last.revision = revision;
    if (revisionChanged) last.turned = false;
    last.press = press;
    last.submit = submit;
    last.change = change;
    last.picker = picker;
    last.authorized = authorized;
    if (revisionChanged) {
      reenableConfirmedButtons(last);
      rearmControls(last);
      // A new revision retires an open confirmation so it cannot send the previous one.
      dismissModals(last);
    }
    if (revisionChanged || changeChanged) refreshChoices(last.items);
    if (revisionChanged || submitChanged) {
      for (const draft of last.drafts.values()) draft.refresh();
    }
    if (nodes.length === 0) root.setAttribute("hidden", "");
    else root.removeAttribute("hidden");
    return;
  }
  // A repaint retires an open confirmation. Focus moves to the opener that
  // replaces it, after the old opener is gone.
  const dismissedAction = last ? dismissModals(last, false) : null;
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
      last.copy === copy &&
      last.draw === draw &&
      Array.isArray(last.items),
  );
  const reused = new Set();
  const nextItems = [];
  const urls = [];
  const modals = [];
  const tabGroups = [];
  const controls = [];
  const previousTabs = sameSession && Array.isArray(last.tabGroups) ? last.tabGroups : [];
  // Inside a named region the app's headings start below Home's own h2.
  const shift = app === "" ? 0 : 2;
  const read = {
    readImage,
    app,
    urls: [],
    shift,
    root,
    drafts,
    press: typeof press === "function" ? press : null,
    copy: typeof copy === "function" ? copy : null,
    draw: typeof draw === "function" ? draw : null,
    previousTabs,
    activeElement: activeEl,
    restoreTabFocus: null,
    modals,
    tabGroups,
    controls,
  };
  for (let i = 0; i < nodes.length; i += 1) {
    const block = nodes[i];
    const key = JSON.stringify(block);
    const oldItem = canReuse && i < last.items.length ? last.items[i] : null;
    if (oldItem && oldItem.key === key && target.children[i] === oldItem.el) {
      reused.add(oldItem);
      nextItems.push(oldItem);
      for (const url of oldItem.urls) urls.push(url);
      if (Array.isArray(oldItem.tabGroups)) {
        for (const group of oldItem.tabGroups) tabGroups.push(group);
      }
      if (Array.isArray(oldItem.modals)) {
        for (const modal of oldItem.modals) modals.push(modal);
      }
      if (Array.isArray(oldItem.controls)) {
        for (const control of oldItem.controls) controls.push(control);
      }
    } else {
      const blockUrls = [];
      read.urls = blockUrls;
      read.choices = [];
      const groupsBefore = tabGroups.length;
      const modalsBefore = modals.length;
      const controlsBefore = controls.length;
      const el = paintBlock(doc, block, read);
      const item = { key, el, urls: blockUrls, choices: read.choices };
      if (tabGroups.length > groupsBefore) item.tabGroups = tabGroups.slice(groupsBefore);
      if (modals.length > modalsBefore) item.modals = modals.slice(modalsBefore);
      if (controls.length > controlsBefore) item.controls = controls.slice(controlsBefore);
      nextItems.push(item);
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
  const paint = {
    seen,
    app,
    revision,
    press,
    submit,
    change,
    picker,
    drafts,
    authorized,
    readImage,
    copy,
    draw,
    target,
    items: nextItems,
    urls,
    modals,
    tabGroups,
    controls,
  };
  painted.set(root, paint);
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
  // A button that brought another beginning, such as the next page of a text,
  // was at the end of the old one. The new one is read from its beginning.
  if (canReuse && last.turned && nextItems[0]?.key !== last.items[0]?.key) root.scrollTop = 0;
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
  if (read.restoreTabFocus && typeof read.restoreTabFocus.focus === "function") {
    read.restoreTabFocus.focus({ preventScroll: true });
  }
  // A rebuilt document gets fresh presses. Reused tabs and confirmations
  // keep their elements, so rearm them the way a new control starts.
  rearmControls(paint);
  if (sameSession && dismissedAction !== null) {
    const opener = modals.find((modal) => modal.action === dismissedAction)?.opener;
    if (opener && !opener.disabled) opener.focus({ preventScroll: true });
  }
}

function buttonStillShown(state, button) {
  return Array.isArray(state.items) && state.items.some((item) => containsNode(item.el, button));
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

function rearmControls(state) {
  if (!state || !Array.isArray(state.controls)) return;
  for (const control of state.controls) control.rearm();
}

function dismissModals(state, restoreFocus = true) {
  let action = null;
  for (const modal of state.modals) {
    if (modal.close(restoreFocus)) action = modal.action;
  }
  return action;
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
  if (ancestor === node) return true;
  if (typeof ancestor.contains === "function") return ancestor.contains(node);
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
  // A person reads the app's name. Its id is only for Home.
  const title = (root.dataset && root.dataset.title) || app;
  if (heading.textContent !== title) heading.textContent = title;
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
    return read.copy ? paintCopy(doc, pre, code.textContent, read) : pre;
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
  if (kind === "media-surface") return paintMedia(doc, block, read);
  if (kind === "toggle" || kind === "select") return paintChoice(doc, block, read);
  if (kind === "tabs") return paintTabs(doc, block, read);
  if (kind === "file-picker-intent") return paintPicker(doc, block, read);
  if (kind === "modal-confirm") return paintConfirm(doc, block, read);
  if (kind === "composer") return paintComposer(doc, block, read);
  if (kind === "button") {
    const button = spans(doc.createElement("button"), block.spans, doc);
    button.type = "button";
    button.setAttribute("type", "button");
    button.dataset.action = String(block.action == null ? "" : block.action);
    button.dataset.blockDisabled = block.disabled === true ? "true" : "false";
    button.disabled = block.disabled === true;
    let pressed = 0;
    const onPress = async () => {
      if (button.disabled) return;
      const state = painted.get(read.root);
      if (!state || !buttonStillShown(state, button)) return;
      if (typeof state.authorized === "function" && !state.authorized()) return;
      if (typeof state.press !== "function") return;
      // A second click before the answer must not send another press.
      button.disabled = true;
      pressed = state.revision;
      state.turned = true;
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
    // A new revision takes a new press, also from a button inside a list.
    if (Array.isArray(read.controls)) {
      read.controls.push({
        rearm() {
          if (painted.get(read.root)?.revision === pressed) return;
          if (button.dataset.blockDisabled !== "true") button.disabled = false;
        },
      });
    }
    return button;
  }
  return spans(doc.createElement("p"), [], doc);
}

// Home copies the text that it shows itself. The app neither asks for that nor
// hears of it, so the button is not one of the app's controls. Home may draw
// such a text itself; until it has, and when it cannot, the text stands there.
function paintCopy(doc, shown, text, { copy, draw }) {
  const wrap = box(doc.createElement("div"));
  const button = box(doc.createElement("button"));
  const status = statusLine(doc);
  button.type = "button";
  button.textContent = "Copy";
  button.onclick = async () => {
    button.disabled = true;
    try {
      await copy(text);
      status.textContent = "Copied.";
    } catch {
      status.textContent = "Could not be copied. Select it and copy it yourself.";
    }
    button.disabled = false;
  };
  for (const node of [shown, button, status]) wrap.appendChild(node);
  if (draw) draw({ wrap, shown, button, status, text });
  return wrap;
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

// The same revision and action gate applies to each declared press control.
function pressControl(control, read, status) {
  let attempt = 0;
  let retryable = false;
  let locked = control.disabled !== false || !read.press || typeof control.action !== "string";
  const api = {
    get locked() {
      return locked;
    },
    get retryable() {
      return retryable;
    },
    rearm() {
      attempt += 1;
      locked = control.disabled !== false || !read.press || typeof control.action !== "string";
      retryable = false;
      status.textContent = "";
      if (typeof api.afterRearm === "function") api.afterRearm();
    },
    shown() {
      const state = painted.get(read.root);
      const currentApp =
        read.root && read.root.dataset && read.root.dataset.app
          ? String(read.root.dataset.app)
          : "";
      if (!state || state.app !== currentApp || state.app === "") return false;
      if (typeof state.authorized === "function" && !state.authorized()) return false;
      return Array.isArray(state.controls) && state.controls.includes(api);
    },
    async send() {
      if (locked || !api.shown()) return;
      const { app, revision, press } = painted.get(read.root);
      if (typeof press !== "function" || revision <= 0) return;
      // A repaint can rearm this same element while its reply is in flight.
      const sent = ++attempt;
      const current = () => sent === attempt && api.shown() && painted.get(read.root).revision === revision;
      locked = true;
      retryable = false;
      status.textContent = "";
      try {
        const result = await press({ app, revision, action: control.action }, current);
        if (!result?.retry) return;
      } catch {
        // A rejected press and an explicit retry have the same recovery.
      }
      if (!current()) return;
      locked = false;
      retryable = true;
      status.textContent = "Home could not confirm this action. Try again.";
    },
  };
  if (Array.isArray(read.controls)) read.controls.push(api);
  return api;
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
  const tabs = (group.tabs = items.map((item, index) => {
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
      const next =
        event.key === "Home"
          ? 0
          : event.key === "End"
            ? tabs.length - 1
            : step
              ? (index + step + tabs.length) % tabs.length
              : -1;
      if (next < 0) return;
      event.preventDefault();
      return activate(next);
    };
    select();
    list.appendChild(tab);
    wrap.appendChild(panel);
    if (read.activeElement && previous?.tabs[index]?.tab === read.activeElement) {
      read.restoreTabFocus = tab;
    }
    if (read.activeElement && previous?.tabs[index]?.panel === read.activeElement) {
      read.restoreTabFocus = panel;
    }
    return { tab, panel, select, control };
  }));
  wrap.appendChild(status);
  function activate(index, retry = false) {
    if (!tabs[index].control.shown()) return;
    tabs[index].tab.focus();
    if (index === group.selected) {
      return retry && tabs[index].control.retryable ? tabs[index].control.send() : undefined;
    }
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
  control.afterRearm = () => {
    opener.disabled = control.locked;
    opener.setAttribute("aria-disabled", String(control.locked));
  };
  const cancel = box(doc.createElement("button"));
  const confirm = box(doc.createElement("button"));
  cancel.type = "button";
  confirm.type = "button";
  cancel.textContent = "Cancel";
  confirm.textContent = "Confirm";
  content.appendChild(prompt);
  content.appendChild(cancel);
  content.appendChild(confirm);
  dialog.appendChild(content);
  wrap.appendChild(opener);
  wrap.appendChild(dialog);
  wrap.appendChild(status);
  const close = (restoreFocus = true) => {
    if (!dialog.open) return false;
    dialog.close();
    if (restoreFocus !== false && control.shown()) opener.focus();
    return true;
  };
  read.modals.push({ action: block.action, opener, close });
  let outside = false;
  opener.onclick = () => {
    if (!control.shown() || control.locked || dialog.open) return;
    outside = false;
    dialog.showModal();
    cancel.focus();
  };
  cancel.onclick = close;
  dialog.oncancel = (event) => {
    event.preventDefault();
    close();
  };
  dialog.onpointerdown = (event) => {
    outside = event.target === dialog;
  };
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
  const earlier = button("Previous files");
  const more = button("More files");
  title.id = "home-frame-picker-" + ++nextWidgetId;
  dialog.setAttribute("aria-labelledby", title.id);
  dialog.style.maxWidth = "min(32rem, 90vw)";
  dialog.style.maxHeight = "85vh";
  title.textContent = "Choose one file";
  opener.type = "button";
  opener.setAttribute("aria-haspopup", "dialog");
  for (const node of [title, cancel, back, retry, status, files, earlier, more]) dialog.appendChild(node);
  for (const node of [opener, dialog, feedback]) wrap.appendChild(node);
  let directory = "";
  let offset = 0;
  let view = 0;
  let answering = false;
  const current = () => {
    const state = painted.get(read.root);
    if (!state?.modals.includes(modal) || !state.app || read.root.dataset.app !== state.app) return null;
    if (state.revision <= 0 || typeof state.picker !== "function") return null;
    if (typeof state.authorized === "function" && !state.authorized()) return null;
    return state;
  };
  const close = (restoreFocus = true) => {
    if (!dialog.open) return false;
    view += 1;
    dialog.close();
    if (restoreFocus && current()) opener.focus();
    return true;
  };
  const modal = { action: block.action, opener, close };
  read.modals.push(modal);
  read.controls.push({
    rearm() {
      answering = false;
      feedback.textContent = "";
      opener.disabled = block.disabled !== false || typeof block.action !== "string" || !current();
      opener.setAttribute("aria-disabled", String(opener.disabled));
    },
  });
  const send = ({ app, revision, picker }, choice) => picker({ app, revision, action: block.action, choice });
  async function answer(choice) {
    const state = current();
    if (answering || !dialog.open || !state) return;
    const turn = view;
    answering = true;
    status.textContent = "Sending your choice…";
    try {
      await send(state, choice);
      if (turn !== view || !current()) return;
      opener.setAttribute("aria-disabled", "true");
      close();
    } catch (error) {
      if (turn !== view || !current()) return;
      if (error.status === 409 && error.message.endsWith("the capability store is full")) {
        status.textContent = "Home has reached its permission limit. Try again later or cancel.";
        answering = false;
      } else if (error.status === 409 && /app cannot read this file|selected file is not available|capability store is busy/.test(error.message)) {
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
    const state = current();
    if (!dialog.open || !state || answering) return;
    const turn = ++view;
    directory = folder;
    offset = start;
    back.disabled = !directory;
    retry.hidden = earlier.hidden = more.hidden = true;
    files.replaceChildren();
    status.textContent = "Loading files…";
    try {
      const choice = { kind: "browse" };
      if (directory) choice.directory = directory;
      if (start) choice.start = start;
      const { entries, next, previous } = await send(state, choice);
      if (turn !== view || !dialog.open || !current() || answering) return;
      more.hidden = !Number.isSafeInteger(next);
      more.onclick = () => browse(directory, next);
      earlier.hidden = !Number.isSafeInteger(previous);
      earlier.onclick = () => browse(directory, previous);
      status.textContent = entries.length ? "" : "This page has no files.";
      for (const entry of entries) {
        const row = doc.createElement("div");
        const item = button(entry.directory ? "Open folder " + entry.name : entry.name);
        item.onclick = () => turn === view && (entry.directory
          ? browse(entry.uri) : answer({ kind: "selected", uri: entry.uri }));
        row.appendChild(item);
        if (typeof entry.uri !== "string") {
          item.disabled = true;
          const why = doc.createElement("span");
          why.textContent = /[#?*]/.test(entry.name)
            ? " Home cannot share a name with #, ? or *. Rename it in Library first."
            : " Home cannot share this name. Rename it in Library first.";
          row.appendChild(why);
        }
        files.appendChild(row);
      }
    } catch {
      if (turn !== view || !dialog.open || !current() || answering) return;
      status.textContent = "Home could not load files in this folder.";
      retry.hidden = false;
    }
  }
  opener.onclick = () => {
    if (!current() || opener.disabled || answering || dialog.open) return;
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

const mediaTypes = new Set(["image/png", "image/jpeg", "image/webp"]);
const maxMediaEncoded = 16 * 1024;
// Home holds the read of a shown picture for up to 900 ms, once, and answers
// any second try at once. So a watched read may take this much longer.
const pictureHoldMs = 1000;
function paintMedia(doc, block, read) {
  const alt = typeof block.alt === "string" ? block.alt : "";
  const { mime, bytes, size } = block;
  const [width, height] = Array.isArray(size) ? size : [];
  if (!read.app || !mediaTypes.has(mime) || typeof bytes !== "string"
    || !bytes.length || bytes.length > maxMediaEncoded || bytes.length % 4 !== 0
    || !/^[A-Za-z0-9+/]+={0,2}$/.test(bytes) || /\s/.test(bytes)
    || !(Number.isSafeInteger(width) && width > 0 && Number.isSafeInteger(height) && height > 0)) {
    const place = box(doc.createElement("p"));
    place.textContent = alt;
    return place;
  }
  const surface = box(doc.createElement("iframe"));
  surface.title = alt || "App media";
  surface.setAttribute("sandbox", "");
  surface.setAttribute("scrolling", "no");
  // The place has the picture's own shape. It is never wider than the screen
  // or the picture, nor higher than most of the screen, so nothing scrolls.
  surface.style.width = `min(100%, ${width}px, calc(70vh * ${width} / ${height}))`;
  surface.style.aspectRatio = `${width} / ${height}`;
  // Only fixed MIME strings and base64 enter this Home-owned document. Home's
  // rules for its pages allow no styles here, so the picture fills its place
  // by plain attributes.
  surface.srcdoc = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:">`
    + `<body topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">`
    + `<img alt="" width="100%" align="top" src="data:${mime};base64,${bytes}">`;
  return surface;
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
  const name = alt !== "" ? alt : "Picture"; // never where the file is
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
  // What the panel shows now: the app, and which opening of it. A frame is
  // painted only while this is what it was when the frame was asked for.
  const showing = () => {
    const { app, opening, frameEpoch } = root.dataset || {};
    return app ? JSON.stringify([String(app), String(opening || ""), String(frameEpoch || "")]) : "";
  };
  let last = showing();
  // Each opening and each closing, also of the same running app.
  let changes = 0;
  // While the tab is in the background Home may have ended this app. What was
  // painted is covered until Home answers again: not seen, not read aloud, and
  // it takes no key or click. Drafts stay, and the focus comes back.
  let covered = false;
  let focused = null;
  const cover = (on) => {
    if (on === covered) return;
    covered = on;
    const doc = root.ownerDocument;
    // An open confirmation is above the page and would not be covered.
    if (on) for (const modal of painted.get(root)?.modals || []) modal.close();
    if (on) focused = doc && containsNode(root, doc.activeElement) ? doc.activeElement : null;
    root.inert = on;
    if (root.style) root.style.opacity = on ? "0" : "";
    if (on || !focused) return;
    const now = doc.activeElement;
    if ((!now || now === doc.body || now === focused) && containsNode(root, focused)) {
      focused.focus({ preventScroll: true });
    }
    focused = null;
  };
  // The read in flight, so a new opening does not wait behind it.
  let reading = null;
  // A picture on the panel is kept only while Home holds a read for it.
  let watch = null;
  const watching = (shown) => watch !== null && watch.shown === shown;
  const hidden = () => {
    if (typeof options.hidden === "function") return options.hidden();
    return typeof document !== "undefined" && document.hidden;
  };
  let retryCurrent;
  const setStatus = (message, canRetry) => {
    retryCurrent = canRetry;
    const el = statusNode(root, root && root.ownerDocument, options.status);
    if (el) el.textContent = message;
  };
  // Another opening, or a close: what was painted before goes at once and the
  // read asked for it ends, also while the tab is in the background.
  const settle = () => {
    const now = showing();
    if (now === last) return;
    last = now;
    changes += 1;
    failures = 0;
    bare = null;
    watch = null;
    setStatus("");
    if (reading) reading.drop();
    cover(false);
    if (!painted.has(root)) return;
    const authorized =
      typeof options.checkAuthority === "function" ? options.checkAuthority() : undefined;
    paintFrame(root, { revision: 0, nodes: [] }, options.readImage, handlePress, authorized, submit, change, picker);
  };
  const repoll = () => {
    settle();
    if (hidden()) return;
    if (busy) {
      again = true;
      return;
    }
    tick();
  };
  const handlePress =
    typeof options.press === "function"
      ? async (payload, isCurrent) => {
          const currentApp = () =>
            root.dataset && root.dataset.app ? String(root.dataset.app) : "";
          const handled = { handled: true };
          const retry = { handled: true, retry: true };
          if (!payload || !payload.app || currentApp() !== payload.app) return retry;
          // The answer belongs to the opening it was pressed in.
          const [at, pressed] = [changes, showing()];
          const current = () => changes === at && showing() === pressed && (!isCurrent || isCurrent());
          try {
            const answer = await Promise.resolve(options.press(payload));
            if (!current()) return handled;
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
            if (!current()) return handled;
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
            setStatus(text || "Could not complete that action. Try again.", isCurrent);
            return retry;
          } catch {
            if (!current()) return handled;
            setStatus("Could not reach Home. Try again.", isCurrent);
            return retry;
          }
        }
      : undefined;
  // A sent text or a changed choice shows its answer at once, as a press does.
  // A refusal for an older screen brings the newer one; the caller still sees it.
  const refreshing = (send) =>
    typeof send === "function"
      ? async (payload) => {
          try {
            const answer = await send(payload);
            repoll();
            return answer;
          } catch (error) {
            if (error && error.status === 409) repoll();
            throw error;
          }
        }
      : send;
  const submit = refreshing(options.submit);
  const change = refreshing(options.change);
  const answerPicker = refreshing(options.picker);
  // Looking through folders is not an answer, so the app's screen stays.
  const picker = typeof options.picker === "function"
    ? (payload) => (payload.choice?.kind === "browse" ? options.picker : answerPicker)(payload)
    : options.picker;
  // A window that nobody sees holds no picture: it asks for it again when it
  // is shown, and Home then says whether the right to it still stands.
  let bare = null;
  let hides = 0;
  // An app that ended with an error. Home tells the reason for a minute; here it
  // stands where the screen was until the person closes it or opens something.
  let ended = null;
  const conceal = () => {
    hides += 1;
    watch = null;
    if (bare) bare();
    bare = null;
  };
  const tick = async () => {
    if (hidden()) conceal();
    if (hidden() || busy) return;
    busy = true;
    const controller = typeof AbortController === "undefined" ? null : new AbortController();
    let timer = 0;
    // The frame answers the app this tick asked about. A switch to another
    // app while the read is in flight drops the late answer, so its blocks
    // and its picture reads stay under the app that started them.
    settle();
    const asked = last;
    const after = watching(asked) ? watch.revision : undefined;
    const authorized =
      typeof options.checkAuthority === "function" ? options.checkAuthority() : undefined;
    const hidAt = hides;
    let dropped = false;
    // Asked at the moment of painting, whatever is painted.
    const here = () => !dropped && showing() === asked;
    const allowed = () => typeof authorized !== "function" || authorized();
    const copy = typeof options.copyFrom === "function" ? options.copyFrom(String(root.dataset?.app || "")) : undefined;
    const draw = typeof options.drawFrom === "function" ? options.drawFrom(String(root.dataset?.app || "")) : undefined;
    const paint = (frame) => {
      if (!hidden()) cover(false);
      paintFrame(root, frame, options.readImage, handlePress, authorized, submit, change, picker, copy, draw);
    };
    try {
      let frame = await Promise.race([
        Promise.resolve(readFrame(controller ? controller.signal : undefined, after)),
        new Promise((_, reject) => {
          reading = { drop() {
            dropped = true;
            if (controller) controller.abort();
            reject(new Error("something else was opened"));
          } };
          timer = scheduleDeadline(() => {
            if (controller) controller.abort();
            reject(new Error("deadline"));
          }, deadlineMs + (after === undefined ? 0 : pictureHoldMs));
        }),
      ]);
      failures = 0;
      if (!here()) return;
      if (!allowed()) {
        if (after !== undefined) paintFrame(root, unavailableFrame);
        bare = ended = null;
        watch = null;
        return;
      }
      if (frame?.ended) {
        const spans = [{ style: "plain", text: String(frame.ended) }];
        ended = { shown: asked, nodes: [{ kind: "paragraph", spans }] };
      }
      if (ended?.shown === asked && !frame?.nodes?.length) frame = { revision: 0, nodes: ended.nodes };
      const picture = frame?.nodes?.some((node) => node?.kind === "media-surface" && node.bytes);
      const without = () => paint({ ...frame, nodes: frame.nodes.map((node) =>
        node?.kind === "media-surface" ? { ...node, mime: null, bytes: null, size: null } : node) });
      if (hidden() && !picture) return;
      // An answer from before the window was hidden is too old for a picture.
      const old = picture && (hidden() || hides !== hidAt);
      if (old) {
        without();
        again = true;
      } else {
        paint(frame);
      }
      bare = picture && !old ? () => { if (showing() === asked) without(); } : null;
      if (retryCurrent && !retryCurrent()) setStatus("");
      watch = bare && Number.isSafeInteger(frame.revision) ? { shown: asked, revision: frame.revision } : null;
    } catch (error) {
      // Home did not fail: this page stopped asking about the app it left.
      if (dropped) return;
      failures += 1;
      const refused = error?.status === 401 || error?.status === 403;
      if (refused) ended = null;
      if ((refused || failures >= 2) && here()) {
        paint(unavailableFrame);
        bare = null;
      } else if (after !== undefined) {
        // One lost answer does not take the app away, but a picture does not
        // stay without one: ask again at once.
        again = true;
      }
      watch = null;
    } finally {
      clearDeadline(timer);
      busy = false;
      reading = null;
      if (again && !hidden()) {
        again = false;
        tick();
      } else if (watching(asked) && options.watchMedia) {
        scheduleDeadline(tick, 0);
      }
    }
  };
  if (typeof options.onRefresh === "function") options.onRefresh(repoll);
  tick();
  const poll = schedulePoll(tick, intervalMs);
  if (typeof document !== "undefined" && typeof options.hidden !== "function") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) return repoll();
      conceal();
      if (reading) reading.drop();
      cover(true);
    });
  }
  return poll;
}
