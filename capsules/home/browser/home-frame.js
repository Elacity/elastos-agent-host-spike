// The owner's Home paints one stored document. Each block is an element.
// Text is textContent. An image is its name, unless the caller supplies a
// read of a grant the presenting app holds, and that read is a blob: URL.
// Media is a picture of one of three kinds, at an address that Home makes.

// What each panel last painted, its press revision, and its picture URLs.
import "./words.js";
const painted = new WeakMap();
const unavailableFrame = { nodes: [] };
// No app hears of this press.
const OPEN_AGAIN = "home.open-again";
// What a person typed into an app that this panel no longer shows, for each
// panel by app. It waits for that app and for the sign-in it was typed in.
const left = new WeakMap();
let nextWidgetId = 0;

// A panel that is one of several windows in Home's page has layers of its own
// (drawing-layers.js). There a dialog covers this window and not all of Home,
// and nothing takes the keyboard from another one.
const layersOf = new WeakMap();

function openDialog(root, dialog, first) {
  const own = layersOf.get(root);
  if (!own) {
    dialog.showModal();
    first.focus();
    return;
  }
  own.over.append(dialog);
  own.layers.open(dialog, { first: () => first });
}

function closeDialog(root, dialog, home) {
  const own = layersOf.get(root);
  if (!own) return dialog.close();
  own.layers.close(dialog);
  return home.append(dialog);
}

function giveKeyboard(root, node, how = () => node.focus({ preventScroll: true })) {
  const own = layersOf.get(root);
  if (own) own.layers.give(node, how);
  else how();
}

// A window with a tree of its own knows there what has the keyboard.
function activeIn(root) {
  const doc = root.ownerDocument;
  const tree = typeof root.getRootNode === "function" ? root.getRootNode() : doc;
  return (tree && tree !== doc && "activeElement" in tree ? tree.activeElement : doc?.activeElement) || null;
}

// Home's own apps speak English. Home says their sentences in the language of
// the person. They mark each name and each text that a person typed: that stays
// as it is. An app of somebody else is shown as it is.
const OWN_APPS = new Set(["people", "services"]);
// The names that the Dock says for them.
const OWN_NAMES = { people: () => say("home.people"), services: () => say("home.sharing"), documents: () => say("home.documents") };
const READ_BY_A_PERSON = new Set(["text", "title", "label", "prompt", "body", "alt", "state", "headers", "rows", "paragraphs"]);
// A field is the same one in every language, by the words of its app.
const asItsAppSaid = new WeakMap();
function inLanguageOfThePerson(app, nodes) {
  if (app === "documents") {
    // All of it is the person's document, except a paragraph that ends with an
    // empty piece: that is a sentence of the app.
    return nodes.map((block) => (block?.spans?.length > 1 && block.spans.at(-1).text === ""
      ? { ...block, spans: block.spans.map((piece) => ({ ...piece, text: say.again(piece.text, app) })) }
      : block));
  }
  if (!OWN_APPS.has(app)) return nodes;
  // Pieces that look the same are one sentence, and a language puts its names
  // where it needs them. Each name stays a piece of its own.
  const together = (list) => {
    if (elastosWords.language() === "en" || list.length < 2) return null;
    const style = list[0]?.style;
    if (style === "code" || !list.every((piece) => typeof piece?.text === "string" && piece.style === style)) return null;
    const names = [];
    const held = list.map((piece) => piece.text.replace(/[\ue000\ue001]/g, "")).join("")
      .replace(/\u2068([^\u2069]*)\u2069?/g, (_, name) => `\ue000${names.push(name) - 1}\ue001`);
    const said = say.marked(held, app);
    if (said === held) return null;
    return said.split(/(\ue000\d+\ue001)/).filter(Boolean).map((text, at) => {
      const name = /^\ue000(\d+)\ue001$/.exec(text)?.[1];
      const piece = { ...list[Math.min(at, list.length - 1)], text: name === undefined ? text : names[name] };
      asItsAppSaid.set(piece, list[Math.min(at, list.length - 1)]);
      return piece;
    });
  };
  const again = (value, name) => {
    if (typeof value === "string") return READ_BY_A_PERSON.has(name) ? say.marked(value, app) : value;
    if (!value || typeof value !== "object" || value.style === "code" || value.kind === "code") return value;
    const told = Array.isArray(value) ? ((name === "spans" || name === "prompt") && together(value)) || value.map((entry) => again(entry, name))
      : Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, again(entry, key)]));
    asItsAppSaid.set(told, value);
    return told;
  };
  return nodes.map((block) => again(block, ""));
}

// Copy the single ID on a profile or connected friend's page. Invitations
// and requests for confirmation have their own controls.
export function peopleProfileId(nodes) {
  if (!Array.isArray(nodes) || !nodes.some(node => node?.action === "view.contacts")
    || nodes.some(node => node?.action === "add.wanted")) return "";
  const text = nodes.find(node => node?.kind === "code")?.text;
  return typeof text === "string" && /^did:key:z[A-Za-z0-9]+$/.test(text) ? text : "";
}

// By the name of the app that was opened: the next run of it goes on with them.
function leaveDrafts(root, { owner, drafts, authorized }) {
  const written = [...drafts].filter(([, draft]) => draft.text !== "" || draft.pending);
  if (owner === "" || written.length === 0) return;
  for (const [, draft] of written) forgetEditor(draft);
  if (!left.has(root)) left.set(root, new Map());
  left.get(root).set(owner, { drafts: new Map(written), authorized });
}

function returnDrafts(root, owner) {
  const apps = left.get(root) ?? new Map();
  for (const [other, { authorized }] of apps) {
    if (typeof authorized === "function" && !authorized()) apps.delete(other);
  }
  const drafts = apps.get(owner)?.drafts ?? new Map();
  apps.delete(owner);
  return drafts;
}

/** What a person wrote in the panel `from` and did not send goes on in the panel
    `to`, which shows the next run of the same app. */
export function handOn(from, to) {
  const last = painted.get(from);
  if (left.has(from)) left.set(to, left.get(from));
  if (last) leaveDrafts(to, last);
}

// A page can reuse another page's actions, even in an identical list.
// The Contacts count changes on the same page. Other numbers can be names.
function pageOf(title) {
  if (Array.isArray(title) && title.length === 1 && /^Contacts \(\d+\)$/.test(title[0]?.text)) {
    return JSON.stringify([{ ...title[0], text: "" }]);
  }
  return JSON.stringify(title ?? null);
}

// The field is gone from the page, and the text is not.
function forgetEditor(draft) {
  draft.editor = null;
  draft.refresh = () => {};
}

// Whoever chooses another language sees it at once, and not with the app's next page.
const repaints = new WeakMap();
function repaintInEveryLanguage(root, repaint) {
  if (!repaints.has(root)) {
    const panel = new WeakRef(root);
    const told = () => {
      const shown = panel.deref();
      if (shown) repaints.get(shown)();
      else globalThis.removeEventListener("elastos:language", told);
    };
    globalThis.addEventListener?.("elastos:language", told);
  }
  repaints.set(root, repaint);
}

export function paintFrame(root, frame, readImage, press, authorized, submit, change, picker, copy, draw) {
  const doc = root.ownerDocument;
  const app = root.dataset && root.dataset.app ? String(root.dataset.app) : "";
  const language = elastosWords.language();
  repaintInEveryLanguage(root, () => {
    if ((root.dataset?.app || "") === app) paintFrame(root, frame, readImage, press, authorized, submit, change, picker, copy, draw);
  });
  const name = root.dataset?.target || app;
  const owner = String(root.dataset?.openedAs || app);
  const nodes = inLanguageOfThePerson(name, frame && Array.isArray(frame.nodes) ? frame.nodes : []);
  const profileId = name === "people" ? peopleProfileId(nodes) : "";
  const revision =
    frame && Number.isSafeInteger(frame.revision) && frame.revision >= 0
      ? frame.revision
      : 0;
  // The same document from the same app is not painted again, so focus and a
  // screen reader's place stay. All controls use the current revision. Only the
  // same app and sign-in can reuse a draft.
  const unavailable = frame === unavailableFrame;
  const seen = JSON.stringify([
    language,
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
      handBack(last);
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
  const activeEl = activeIn(root);
  if (last && last.app !== app) leaveDrafts(root, last);
  const drafts = sameSession ? last.drafts : returnDrafts(root, owner);
  const went = sameSession ? last.went : new Map();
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
  const target = app === "" ? root : openRegion(root, doc, name);
  const canReuse = Boolean(
    sameSession &&
      last.target === target &&
      last.language === language &&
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
  // By the app's own words, whatever language the page speaks.
  const page = pageOf((Array.isArray(frame?.nodes) ? frame.nodes : []).find((block) => block?.kind === "heading")?.spans);
  const read = {
    readImage,
    app,
    urls: [],
    shift,
    root,
    drafts,
    page,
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
    const copyId = Boolean(profileId && block?.kind === "code" && block.text === profileId);
    const key = JSON.stringify([block, copyId]);
    const oldItem = canReuse && i < last.items.length ? last.items[i] : null;
    const samePage = oldItem?.composerPage === undefined || oldItem.composerPage === page;
    if (oldItem && oldItem.key === key && target.children[i] === oldItem.el && samePage) {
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
      read.composerPage = undefined;
      const groupsBefore = tabGroups.length;
      const modalsBefore = modals.length;
      const controlsBefore = controls.length;
      const el = copyId ? paintCopy(doc, null, profileId, read) : paintBlock(doc, block, read);
      const item = { key, el, urls: blockUrls, choices: read.choices };
      if (read.composerPage !== undefined) item.composerPage = read.composerPage;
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
    language,
    app,
    owner,
    revision,
    press,
    submit,
    change,
    picker,
    nodes,
    drafts,
    went,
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
  handBack(paint);
  // Whoever sent something from a field goes on writing in the same field of the
  // page that answers. A page that somebody else turned takes no keys.
  const answered = focusedDraft && !containsNode(target, focusedDraft.editor) &&
    (focusedDraft.pending || focusedDraft.sent === last.revision) &&
    [...drafts.values()].find((draft) => draft.asks === focusedDraft.asks && containsNode(target, draft.editor));
  if (answered) {
    if (!focusedDraft.pending && !answered.text) {
      answered.text = focusedDraft.text;
      focusedDraft.text = "";
    }
    answered.refresh();
    if (!answered.editor.disabled) {
      answered.editor.focus({ preventScroll: true });
      answered.editor.setSelectionRange(answered.text.length, answered.text.length);
    }
  }
  for (const [field, draft] of drafts) {
    if (!containsNode(target, draft.editor)) {
      // Keep the text and pending send, but release the old page's controls.
      if (draft.editor) forgetEditor(draft);
      if (!draft.text && !draft.pending) drafts.delete(field);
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
  if (canReuse && last.turned) {
    const paging = (name === "people" && (last.turned === "more.people" || last.turned === "more.public"))
      || (name === "documents" && /^(document|outline)\.\d+$/.test(last.turned));
    if (paging || nextItems[0]?.key !== last.items[0]?.key) root.scrollTop = 0;
  }
  if (activeAction !== null) {
    const nowActive = activeIn(root);
    const stillFocused =
      nowActive &&
      containsNode(root, nowActive) &&
      nowActive.dataset &&
      nowActive.dataset.action === activeAction &&
      nowActive.disabled !== true;
    if (!stillFocused) {
      const match = findActionButton(target, activeAction);
      if (match && match.disabled !== true && typeof match.focus === "function") {
        giveKeyboard(root, match);
      }
    }
  } else if (nodes.length > 0) {
    // An empty poll hides the frame, and the first region detaches Close.
    // Either drop happens before this paint; put Close back when it had the
    // frame, or when this is the first document and focus is still in it.
    const nowActive = activeIn(root);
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
    if (opener && !opener.disabled) giveKeyboard(root, opener);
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
  const title = (Object.hasOwn(OWN_NAMES, app) && root.dataset?.title && elastosWords.language() !== "en" ? OWN_NAMES[app]() : root.dataset?.title) || app;
  if (heading.textContent !== title) heading.textContent = title;
  if (!heading.id) heading.id = (root.id || `home-v2-frame-${++nextWidgetId}`) + "-name";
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
    const invite = read.draw && code.textContent.includes("\n");
    return read.copy && (invite || !read.root.dataset?.target) ? paintCopy(doc, pre, code.textContent, read) : pre;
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
      state.turned = button.dataset.action;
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
          ? say("home.home_could_not_confirm_this_action_try_again")
          : say("home.this_action_is_no_longer_available");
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
// hears of it, so the button is none of the app's controls. Home may draw such a
// text itself; until then, and when it cannot, the text stands there.
function paintCopy(doc, shown, text, { copy, draw }) {
  const wrap = box(doc.createElement("div"));
  const button = box(doc.createElement("button"));
  const status = statusLine(doc);
  button.type = "button";
  if (!copy) return wrap;
  button.textContent = shown ? say("home.copy") : say("home.copy_id");
  if (!shown) button.dataset.copyId = "";
  // `false` when the person has to copy it by hand. Then it stands there.
  button.onclick = async () => {
    button.disabled = true;
    const copied = await (async () => copy(text))().then(() => true, () => false);
    if (!copied && !shown) {
      shown = box(doc.createElement("code"));
      shown.textContent = text;
      wrap.appendChild(shown);
    }
    status.textContent = copied ? say("home.copied") : say("home.could_not_be_copied_select_it_and_copy_it");
    button.disabled = false;
    return copied;
  };
  if (shown) wrap.appendChild(shown);
  for (const node of [button, status]) wrap.appendChild(node);
  if (shown && draw) draw({ wrap, shown, button, status, text });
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
        ? say("home.home_could_not_confirm_this_change_try_again")
        : say("home.this_control_is_no_longer_available");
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
      status.textContent = say("home.home_could_not_confirm_this_action_try_again");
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
  list.setAttribute("aria-label", say("home.tabs"));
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
  cancel.textContent = say("home.cancel");
  confirm.textContent = say("home.confirm");
  content.appendChild(prompt);
  content.appendChild(cancel);
  content.appendChild(confirm);
  dialog.appendChild(content);
  wrap.appendChild(opener);
  wrap.appendChild(dialog);
  wrap.appendChild(status);
  const close = (restoreFocus = true) => {
    if (!dialog.open) return false;
    closeDialog(read.root, dialog, wrap);
    if (restoreFocus !== false && control.shown()) giveKeyboard(read.root, opener, () => opener.focus());
    return true;
  };
  read.modals.push({ action: block.action, opener, close });
  let outside = false;
  opener.onclick = () => {
    if (!control.shown() || control.locked || dialog.open) return;
    outside = false;
    openDialog(read.root, dialog, cancel);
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

// The app has not got the file, and another try or another file may work.
export function refusal(error) {
  if (error.status !== 409) return "";
  if (error.message.endsWith("the capability store is full")) {
    return say("home.home_has_reached_its_permission_limit_try");
  }
  return /app cannot read this file|selected file is not available|capability store is busy/.test(error.message)
    ? say("home.home_could_not_share_this_file_choose_another") : "";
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
  const cancel = button(say("home.cancel"));
  const back = button(say("home.up_one_folder"));
  const retry = button(say("home.reload_folder"));
  const earlier = button(say("home.previous_files"));
  const more = button(say("home.more_files"));
  title.id = "home-frame-picker-" + ++nextWidgetId;
  dialog.setAttribute("aria-labelledby", title.id);
  dialog.style.maxWidth = "min(32rem, 90vw)";
  dialog.style.maxHeight = "85vh";
  title.textContent = say("home.choose_one_file");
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
  // Home's own window for choosing, while it is open. The preview of an app has
  // none, and shows the list below.
  let chooser = null;
  const close = (restoreFocus = true) => {
    if (chooser) {
      chooser.close();
      return true;
    }
    if (!dialog.open) return false;
    view += 1;
    closeDialog(read.root, dialog, wrap);
    if (restoreFocus && current()) giveKeyboard(read.root, opener, () => opener.focus());
    return true;
  };
  const modal = {
    action: block.action, opener, close,
    answered() {
      answering = true;
      opener.setAttribute("aria-disabled", "true");
    },
  };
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
  const unconfirmed = () => {
    opener.setAttribute("aria-disabled", "true");
    feedback.textContent = say("home.home_could_not_confirm_your_choice_open_the");
  };
  function chooseInWindow(state) {
    const ask = async (choice) => {
      const now = current();
      if (!now) throw new Error(say.english("home.the_app_shows_something_else_now"));
      return send(now, choice);
    };
    chooser = state.picker.chooser({
      document: doc,
      app: read.root.dataset.title || state.app,
      action: block.action,
      browse: (folder, start) => ask({
        kind: "browse", ...(folder ? { directory: folder } : {}), ...(start ? { start } : {}),
      }),
      async choose(uri) {
        try {
          await ask({ kind: "selected", uri });
          opener.setAttribute("aria-disabled", "true");
        } catch (error) {
          if (refusal(error)) throw new Error(refusal(error));
          unconfirmed();
        }
      },
      cancel: () => { ask({ kind: "cancelled" }).catch(() => {}); },
      closed() {
        chooser = null;
        if (current()) giveKeyboard(read.root, opener, () => opener.focus());
      },
    });
  }
  async function answer(choice) {
    const state = current();
    if (answering || !dialog.open || !state) return;
    const turn = view;
    answering = true;
    status.textContent = say("home.sending_your_choice");
    try {
      await send(state, choice);
      if (turn !== view || !current()) return;
      opener.setAttribute("aria-disabled", "true");
      close();
    } catch (error) {
      if (turn !== view || !current()) return;
      if (refusal(error)) {
        status.textContent = refusal(error);
        answering = false;
      } else {
        unconfirmed();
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
    status.textContent = say("home.loading_files");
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
      status.textContent = entries.length ? "" : say("home.this_page_has_no_files");
      for (const entry of entries) {
        const row = doc.createElement("div");
        const item = button(entry.directory ? say("home.open_folder_name", { name: entry.name }) : entry.name);
        item.onclick = () => turn === view && (entry.directory
          ? browse(entry.uri) : answer({ kind: "selected", uri: entry.uri }));
        row.appendChild(item);
        if (typeof entry.uri !== "string") {
          item.disabled = true;
          const why = doc.createElement("span");
          why.textContent = /[#?*]/.test(entry.name)
            ? ` ${say("home.home_cannot_share_a_name_with_or_rename_it_in")}`
            : ` ${say("home.home_cannot_share_this_name_rename_it_in")}`;
          row.appendChild(why);
        }
        files.appendChild(row);
      }
    } catch {
      if (turn !== view || !dialog.open || !current() || answering) return;
      status.textContent = say("home.home_could_not_load_files_in_this_folder");
      retry.hidden = false;
    }
  }
  opener.onclick = () => {
    const state = current();
    if (!state || opener.disabled || answering || dialog.open || chooser) return;
    if (typeof state.picker.chooser === "function") return chooseInWindow(state);
    openDialog(read.root, dialog, cancel);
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

/** What a field asks for, whichever page of a long text it stands on. */
const asksOf = (block) => JSON.stringify([block.action, asItsAppSaid.get(block.spans) ?? block.spans]);

// An app that cannot use what a person sent shows the text again right above its
// field. Then it is back in the field, to be mended, once. The app has a sign of
// its own for each letter that no screen of Home takes.
const asShown = (text) => text.trim().replace(/\p{Cc}/gu, " ").replace(/[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu, "\ufffd");
function handBack({ nodes, drafts, went, revision }) {
  nodes.forEach((block, at) => {
    if (block?.kind !== "composer") return;
    const above = nodes[at - 1], asks = asksOf(block), last = went.get(asks);
    const draft = [...drafts.values()].find((one) => one.asks === asks && one.editor);
    if (!draft || !last || draft.pending || draft.text || above?.kind !== "code") return;
    if (revision <= last.revision || above.text !== asShown(last.text)) return;
    draft.text = last.text;
    went.delete(asks);
  });
}

function paintComposer(doc, block, read) {
  const { root, drafts, page } = read;
  read.composerPage = page;
  const action = block.action;
  const field = JSON.stringify([page, action, asItsAppSaid.get(block.spans) ?? block.spans]);
  const draft = drafts.get(field) ?? { text: "", pending: false };
  drafts.set(field, draft);
  draft.asks = asksOf(block);
  const form = box(doc.createElement("form"));
  const label = spans(doc.createElement("label"), block.spans, doc);
  const editor = box(doc.createElement("textarea"));
  editor.maxLength = maxSubmitBytes;
  editor.value = draft.text;
  label.appendChild(editor);
  form.appendChild(label);
  const button = box(doc.createElement("button"));
  button.type = "submit";
  button.textContent = say("home.send");
  form.appendChild(button);
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  form.appendChild(status);
  const current = () => {
    const state = painted.get(root);
    return state && state.drafts.get(field) === draft && draft.editor === editor &&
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
    status.textContent = say.again(draft.message || "");
  };
  draft.refresh = refresh;
  draft.editor = editor;
  editor.oninput = () => {
    const state = current();
    if (state && !draft.pending) {
      state.went.delete(draft.asks);
      draft.text = editor.value;
      draft.message = "";
      status.textContent = "";
    }
  };
  const tooLong = (text) => {
    if (new TextEncoder().encode(text).length <= maxSubmitBytes) return false;
    draft.message = say("home.use_at_most_1_000_utf_8_bytes");
    refresh();
    return true;
  };
  // Check the whole paste before the field can cut off its end.
  editor.onpaste = (event) => {
    if (!event.clipboardData || draft.pending || !current()) return;
    const paste = event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n");
    const next = editor.value.slice(0, editor.selectionStart) + paste + editor.value.slice(editor.selectionEnd);
    if (tooLong(next)) event.preventDefault();
  };
  form.onsubmit = async (event) => {
    event.preventDefault();
    const state = current();
    if (button.disabled || !state) return;
    const { app, revision, submit } = state;
    const text = editor.value;
    if (tooLong(text)) return;
    const went = state.went;
    went.set(draft.asks, { text, revision });
    draft.text = text;
    draft.pending = true;
    draft.message = "";
    refresh();
    try {
      await submit({ app, revision, action, text });
      draft.sent = revision;
      draft.text = "";
    } catch {
      went.delete(draft.asks);
      draft.message = say("home.home_could_not_confirm_the_send_your_draft_is");
    } finally {
      draft.pending = false;
      // The next screen can be there before the answer to the send.
      const now = painted.get(root);
      if (now?.went === went) handBack(now);
      draft.refresh();
    }
  };
  editor.onkeydown = (event) => {
    if (event.key !== "Enter" || event.shiftKey || event.isComposing || event.keyCode === 229) return;
    event.preventDefault();
    if (!event.repeat) return button.click();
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
  // A picture of Home's own page. Home makes its address, and the kind is one of
  // the three above, so whoever opens it alone has a picture and no page either.
  const picture = box(doc.createElement("img"));
  const letters = Uint8Array.from(atob(bytes), (letter) => letter.charCodeAt(0));
  const url = URL.createObjectURL(new Blob([letters], { type: mime }));
  // Let go with the block: when the right to it ends, the picture is gone.
  read.urls.push(url);
  picture.setAttribute("data-frame-part", "media");
  picture.alt = alt || say("home.app_media");
  picture.src = url;
  // The place has the picture's own shape. It is never wider than the window
  // or the picture, nor higher than most of the window, so nothing scrolls.
  picture.style.width = `min(100%, ${width}px, calc(70cqh * ${width} / ${height}))`;
  picture.style.aspectRatio = `${width} / ${height}`;
  return picture;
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
      note.textContent = say("home.some_content_was_shortened");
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
  region.setAttribute("aria-label", say("home.table_scroll_if_needed"));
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
  const name = alt !== "" ? alt : say("home.picture"); // never where the file is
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

/** What a person wrote here and has not sent. */
export const unsentIn = (root) => [...(painted.get(root)?.drafts.values() || [])].some((draft) => draft.text !== "");

export function startHomeFrame(root, readFrame, intervalMs = 2000, options = {}) {
  const schedulePoll = options.setInterval || setInterval;
  const scheduleDeadline = options.setTimeout || setTimeout;
  const clearDeadline = options.clearTimeout || clearTimeout;
  const deadlineMs = options.deadlineMs == null ? 1500 : options.deadlineMs;
  if (options.layers) layersOf.set(root, options.layers);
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
  // The opening for which the first painted frame was already reported to Home.
  let reported = "";
  // While the tab is in the background Home may have ended this app. The picture
  // is covered until Home answers again: not seen, not read aloud, no key and no
  // click. Drafts stay, and the focus comes back.
  let covered = false;
  let focused = null;
  const cover = (on) => {
    if (on === covered) return;
    covered = on;
    const doc = root.ownerDocument;
    // An open confirmation is above the page and would not be covered.
    if (on) for (const modal of painted.get(root)?.modals || []) modal.close();
    if (on) focused = containsNode(root, activeIn(root)) ? activeIn(root) : null;
    root.inert = on;
    if (root.style) root.style.opacity = on ? "0" : "";
    if (on || !focused) return;
    const now = activeIn(root);
    if ((!now || now === doc.body || now === focused) && containsNode(root, focused)) giveKeyboard(root, focused);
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
    reported = "";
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
  // Its window closed: no read, no timer and no picture is left.
  let over = false;
  const repoll = () => {
    if (over) return;
    settle();
    if (hidden()) return conceal();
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
            // The button that Home itself put under the words of an ended app.
            const answer = await (ended?.shown === pressed && payload.action === OPEN_AGAIN
              ? options.openAgain() : options.press(payload));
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
                const stillShown = () => painted.get(root)?.revision === payload.revision;
                if (stillShown()) setStatus(say("home.this_document_changed_it_will_refresh"), stillShown);
                repoll();
                return handled;
              }
              if (lower.includes("already pressed")) {
                setStatus(say("home.that_button_was_already_pressed"));
                return handled;
              }
            }
            setStatus(text || say("home.could_not_complete_that_action_try_again"), isCurrent);
            return retry;
          } catch {
            if (!current()) return handled;
            setStatus(say("home.could_not_reach_home_try_again"), isCurrent);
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
    ? Object.assign(
      (payload) => (payload.choice?.kind === "browse" ? options.picker : answerPicker)(payload),
      { chooser: options.chooser },
    )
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
    if (over) return;
    if (hidden()) conceal();
    if (hidden() || busy) return;
    busy = true;
    const controller = typeof AbortController === "undefined" ? null : new AbortController();
    let timer = 0;
    // The frame answers the app this tick asked about. A switch to another app
    // meanwhile drops the late answer, so its blocks and picture reads stay
    // under the app that started them.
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
    const paint = (frame, error) => {
      if (!hidden()) cover(false);
      paintFrame(root, frame, options.readImage, handlePress, authorized, submit, change, picker, copy, draw);
      options.onAvailability?.(frame !== unavailableFrame, error);
    };
    try {
      let frame = await Promise.race([
        Promise.resolve(readFrame(controller ? controller.signal : undefined, after)),
        new Promise((_, reject) => {
          reading = { drop() {
            dropped = true;
            if (controller) controller.abort();
            reject(new Error(say.english("home.something_else_was_opened")));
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
      if (frame?.nodes?.length) ended = null;
      // The first word stays: once Home has forgotten the run it no longer knows why.
      else if (frame?.ended && ended?.shown !== asked) ended = { shown: asked, why: String(frame.ended) };
      if (ended?.shown === asked) {
        const words = (text) => [{ style: "plain", text }];
        const nodes = [{ kind: "paragraph", spans: words(ended.why) }];
        if (options.openAgain) nodes.push({ kind: "button", action: OPEN_AGAIN, spans: words(say("home.open_again")) });
        frame = { revision: 0, nodes };
      }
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
        if (typeof options.onPainted === "function" && frame?.nodes?.length && reported !== asked) {
          reported = asked;
          const paintedApp = String(root.dataset?.opening || root.dataset?.app || "");
          const raf = typeof requestAnimationFrame === "function"
            ? requestAnimationFrame
            : (fn) => scheduleDeadline(fn, 0);
          raf(() => raf(() => {
            if (!over && showing() === asked) options.onPainted(paintedApp);
          }));
        }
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
        paint(unavailableFrame, error);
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
      if (over) return;
      if (again && !hidden()) {
        again = false;
        tick();
      } else if (watching(asked) && options.watchMedia) {
        scheduleDeadline(tick, 0);
      }
    }
  };
  // The desktop chooser sends its answer outside this panel. Keep focus on the
  // button, but only a new revision can take another press, even with identical text.
  options.onPickerAnswered?.((revision, action) => {
    const state = painted.get(root);
    if (!state || state.revision !== revision) return;
    state.modals.find((modal) => modal.action === action)?.answered?.();
    repoll();
  });
  if (typeof options.onRefresh === "function") options.onRefresh(repoll);
  tick();
  const poll = schedulePoll(tick, intervalMs);
  if (typeof document !== "undefined" && typeof options.hidden !== "function") {
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) return repoll();
      conceal();
      if (reading) reading.drop();
      cover(true);
    }, { signal: options.signal });
  }
  options.signal?.addEventListener("abort", () => {
    over = true;
    (options.clearInterval || clearInterval)(poll);
    if (reading) reading.drop();
    const last = painted.get(root);
    if (last) dismissModals(last, false);
    for (const url of last?.urls || []) forgetUrl(url);
    painted.delete(root);
  }, { once: true });
  return poll;
}
