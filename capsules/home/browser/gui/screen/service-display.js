// A moving picture that one of Home's services makes, such as a website in
// Browser. Home's own page connects to it, plays its sound and brings it the
// keys, the pointer, touch, a copy and a paste. The app that shows it says only
// where on its screen it stands: it gets no picture, no key and no address.
//
//   const display = attachServiceDisplay({ host, label, ask, writeText });
//   display.detach();
//
// `host` is the empty element of the surface. `ask(message)` carries one message
// to the service for this app and this picture and gives its answer, or throws an
// error with `why` ("not_found", "conflict", ...) and a text for the person.

import "../words.js";
import { createBrowserClipboardBridge } from "./browser-clipboard.js?v=browser-20261022d";
import { bindBrowserInputSurface } from "./browser-input-surface.js?v=browser-20261031d";
import { DATACHANNEL_INPUT_SETTLE_MS, selkiesMessagesForInput } from "./browser-input.js?v=browser-20261031a";
import { createBrowserRemoteDisplay } from "./browser-remote-display.js?v=browser-20261231a";
import { createBrowserFrameFence, observeBrowserStage } from "./browser-resize.js?v=browser-20261031d";

const MAX_WAITING_INPUTS = 128;
const INPUT_BARRIER_MS = 3_000;
const NOTE_MS = 4_200;
// A lost picture comes back by itself. After the last try the person decides.
const AGAIN_MS = [500, 2_000, 5_000, 10_000];
// A phone's keyboard says that it deletes only when there is something to delete.
const GUARD = "\u200b";
// These answer when the Engine has done them, so what follows meets the result.
const ANSWERED = new Set(["click", "paste_text", "resize"]);

function addStyles(host, document) {
  // A window with a tree of its own brings them with its other styles.
  if (host.getRootNode?.() instanceof (globalThis.ShadowRoot || Function)) return;
  const href = new URL("./service-display.css", import.meta.url).href;
  if ([...document.querySelectorAll("link[rel=stylesheet]")].some((link) => link.href === href)) return;
  const link = document.createElement("link");
  link.rel = "stylesheet";
  link.href = href;
  document.head.append(link);
}

// A web browser that lacks the format of the picture lacks it at the next try too.
const NO_FORMAT = new Set(["viewer_no_h264", "viewer_no_picture_format"]);

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export function attachServiceDisplay({
  host, label, ask, writeText,
  onActive = () => {}, onEnded = () => {},
  createDisplay = createBrowserRemoteDisplay, bindInput = bindBrowserInputSurface,
  observeStage = observeBrowserStage, retryMs = AGAIN_MS,
}) {
  const document = host.ownerDocument;
  addStyles(host, document);
  const make = (tag, className, parent) => {
    const element = document.createElement(tag);
    element.className = className;
    parent.append(element);
    return element;
  };
  const stage = make("div", "service-display", host);
  stage.tabIndex = -1;
  const keyboard = make("textarea", "service-display-keyboard", stage);
  keyboard.setAttribute("aria-label", label);
  for (const [name, value] of [["autocomplete", "off"], ["autocapitalize", "off"], ["spellcheck", "false"]]) {
    keyboard.setAttribute(name, value);
  }
  const video = make("video", "service-display-picture", stage);
  video.autoplay = true;
  video.playsInline = true;
  video.muted = true;
  video.hidden = true;
  const empty = make("div", "service-display-empty", stage);
  const note = make("div", "service-display-note", stage);
  note.setAttribute("role", "status");
  const again = make("button", "service-display-again", stage);
  again.type = "button";
  again.hidden = true;

  let attached = true;
  let turn = 0;
  let session = null;
  let view = null;
  let transport = "runtime_route";
  let protocol = "elastos_json";
  let generation = null;
  let tries = 0;
  // Whether this device showed the picture before. Then it can, and a cut is only a cut.
  let shown = false;
  // The picture is sent to Home's computer and did not come here. This may be another device, or a cut.
  let missed = false;
  // The sound of this connection broke off.
  let silent = false;
  let noteTimer = 0;
  let queue = null;
  let sent = null;
  let copies = 0;
  let abort = new AbortController();

  function announce(text, { sticky = false } = {}) {
    if (!attached || text === null) return;
    clearTimeout(noteTimer);
    note.textContent = text || "";
    note.hidden = !text;
    if (text && !sticky) noteTimer = setTimeout(() => { note.hidden = true; }, NOTE_MS);
  }

  // The words of the shared parts name what a person does not know.
  const plain = (error) => {
    const text = String(error?.message || "");
    // The word about the first one that was lost stays.
    if (error?.follows) return null;
    if (error?.why) return text;
    if (/still being delivered/.test(text)) return say("home-gui.the_page_is_still_catching_up_look_at_it");
    if (/busy/.test(text)) return say("home-gui.the_page_is_busy_try_again_in_a_moment");
    return say("home-gui.the_page_did_not_take_this_try_again");
  };

  function offer(text, action, { aside = false } = {}) {
    again.className = aside ? "service-display-again service-display-aside" : "service-display-again";
    again.textContent = text;
    again.hidden = false;
    again.onclick = () => {
      again.hidden = true;
      action();
    };
  }

  const owner = () => session && attached ? session : null;
  const same = (left, right) => Boolean(left && right && left === right);

  const display = createDisplay({
    debugMetrics: false,
    fetchJson: (_place, { body }) => ask({ type: "signal", signal: body }),
    getCurrentDisplayMode: () => (session ? "webrtc_remote_display" : ""),
    getLastPageStatus: () => null,
    supportsDisplayGeneration: () => true,
    captureViewerOwnerGuard: () => {
      const mine = session;
      return () => same(owner(), mine);
    },
    handleRemoteInputChannelMessage: (event) => clipboard.handleRemoteInputChannelMessage(event),
    handleRemoteInputChannelTeardown: () => clipboard.teardownRemoteClipboard(),
    onRecoveryRequired: async (_reason, options) => {
      if (options?.reached) missed = false;
      else if (options?.failureKind === "viewer_elsewhere" && !shown) missed = true;
      lost(session, options?.error);
    },
    // A browser plays no sound before the first press, and nobody can see that.
    onSoundWaits: (waits) => {
      const words = say("home-gui.press_the_page_to_hear_its_sound");
      // No press brings a sound whose connection broke off.
      if (waits) announce(silent ? say("home-gui.there_is_no_sound_for_this_page") : words);
      else if (note.textContent === words) announce("");
    },
    onSoundLost: () => soundLost(),
    remoteVideo: video,
    renderEmpty: empty,
    renderPanel: stage,
    resetPageStatus: () => {},
    setActiveBrowserPage: () => {
      tries = 0;
      shown = true;
      missed = false;
      announce("");
      resize.opened();
    },
    setDisplayInput: (input, words) => { transport = input; protocol = words; },
    updateMetrics: () => {},
  });

  // What stands while there is no picture. Where Browser shows websites helps more than that it tries again.
  const tell = (words) => announce(missed ? say("home-gui.browser_shows_websites_on_the_computer") : words, { sticky: true });

  async function connect(retry = false) {
    const mine = ++turn;
    display.close();
    session = null;
    silent = false;
    forgetInput();
    again.hidden = true;
    abort.abort();
    abort = new AbortController();
    const { signal } = abort;
    try {
      if (!retry) generation = null;
      const answer = await ask(retry ? { type: "connect", display_generation: generation } : { type: "connect" });
      if (!attached || mine !== turn) return;
      generation = answer.display.display_generation ?? null;
      session = { mine };
      view = { width: Number(answer.display.width), height: Number(answer.display.height) };
      await display.connect({ ...answer.display, signaling_url: "/api/apps/browser/pages/" }, answer.page, { signal });
      if (!attached || mine !== turn) return;
      if (!display.isTrackReady()) tell(say("home-gui.waiting_for_the_picture"));
    } catch (error) {
      if (attached && mine === turn) lost(session, error);
    }
  }

  function lost(of, error = null) {
    if (!attached || (of && of !== session)) return;
    const mine = ++turn;
    display.close();
    session = null;
    forgetInput();
    if (error?.why === "not_found" || error?.why === "denied") {
      announce("");
      onEnded();
      return;
    }
    if (NO_FORMAT.has(error?.runtimeOwnedFailureKind)) {
      announce(say("home-gui.this_web_browser_cannot_show_websites"), { sticky: true });
      offer(say("home-gui.try_again"), () => { tries = 0; void connect(); });
      return;
    }
    // Another window or device shows it now. It would be taken back and forth.
    if (error?.why === "conflict") {
      announce(say("home-gui.this_page_is_shown_in_another_window"), { sticky: true });
      offer(say("home-gui.show_it_here"), () => { tries = 0; void connect(); });
      return;
    }
    if (tries >= retryMs.length) {
      tell(say("home-gui.the_picture_did_not_come_back"));
      offer(say("home-gui.try_again"), () => { tries = 0; void connect(); });
      return;
    }
    tell(say("home-gui.the_picture_was_interrupted_it_comes_back"));
    void wait(retryMs[tries++]).then(() => { if (attached && mine === turn) void connect(true); });
  }

  // The picture and its sound have a connection each, and only a new picture brings
  // a new sound. What a person types meanwhile would be lost, so the person decides.
  // The button is beside the page, and a press on the page ends it.
  function soundLost() {
    if (!attached || !session) return;
    silent = true;
    announce(say("home-gui.there_is_no_sound_for_this_page"));
    // One that waits for a press already, to copy something, goes first.
    if (again.hidden) offer(say("home-gui.try_the_sound_again"), () => { void connect(true); }, { aside: true });
  }

  // -- what the person does --------------------------------------------------

  function forgetInput() {
    clipboard.teardownRemoteClipboard();
    queue = null;
    sent = null;
    fence.reset();
  }

  function noteSent() {
    sent = {
      channel: display.currentInputChannelGeneration(),
      at: Date.now(),
      drained: display.inputBufferedAmount() === 0 ? Date.now() : 0,
    };
  }

  // The direct way has no answer. What needs one waits until the Engine had
  // time for all that went before, and fails rather than overtake it.
  async function settled() {
    const deadline = Date.now() + INPUT_BARRIER_MS;
    while (sent) {
      const now = Date.now();
      if (!display.inputChannelOpen() || display.currentInputChannelGeneration() !== sent.channel || now >= deadline) {
        sent = null;
        throw new Error(say.english("home-gui.input_is_still_being_delivered"));
      }
      if (display.inputBufferedAmount() > 0) sent.drained = 0;
      else if (!sent.drained) {
        const drained = Number(display.lastInputDrainAt() || 0);
        sent.drained = drained >= sent.at ? drained : now;
      }
      if (sent.drained && now >= sent.drained + DATACHANNEL_INPUT_SETTLE_MS) sent = null;
      else await wait(10);
    }
  }

  async function send(event, { focus = true, isStale = null } = {}) {
    const mine = owner();
    if (!mine) return undefined;
    queue ||= { tail: Promise.resolve(), waiting: 0, failed: false };
    const line = queue;
    if (line.waiting >= MAX_WAITING_INPUTS) throw new Error(say.english("home-gui.input_is_busy"));
    line.waiting += 1;
    const pending = line.tail.then(async () => {
      if (!same(owner(), mine) || isStale?.()) return undefined;
      if (line.failed) throw Object.assign(new Error(say.english("home-gui.input_before_this_was_lost")), { follows: true });
      if (transport === "datachannel" && !ANSWERED.has(event.type)) {
        display.sendInputMessages(encode(event));
        noteSent();
        if (focus) keyboard.focus({ preventScroll: true });
        return undefined;
      }
      await settled();
      if (!same(owner(), mine)) return undefined;
      const answer = await ask({ type: "input", event });
      if (event.type !== "resize" && answer?.accepted === false) throw new Error(say.english("home-gui.the_page_took_no_input"));
      if (answer?.width && answer?.height) view = { width: Number(answer.width), height: Number(answer.height) };
      if (focus && same(owner(), mine)) keyboard.focus({ preventScroll: true });
      return answer;
    });
    line.tail = pending.catch(() => {
      // Only the size is unknown after a resize; the fence holds the pointer.
      if (event.type === "resize") return;
      // Nobody knows what arrived. What was typed after it does not follow.
      line.failed = true;
      if (queue === line) queue = null;
    });
    try {
      return await pending;
    } finally {
      line.waiting -= 1;
    }
  }

  function encode(event) {
    return protocol === "selkies_v1"
      ? selkiesMessagesForInput(event, view)
      : [JSON.stringify({ schema: "elastos.browser.input-event/v1", event })];
  }

  const clipboard = createBrowserClipboardBridge({
    createClipboardRequestIdFn: () => `picture-copy-${copies += 1}`,
    friendlyOpenError: plain,
    getCurrentPage: () => (owner() ? { page_id: String(session.mine) } : null),
    sendBrowserInput: send,
    showStatus: announce,
    // Some browsers copy only in the moment of a press. Then there is one to press.
    writeHostClipboardTextFn: (text) => writeText(text).catch(() => new Promise((copied, failed) => {
      offer(say("home-gui.copy_the_marked_text"), () => writeText(text).then(copied, failed));
    })),
  });

  const fence = createBrowserFrameFence(video);
  const resize = observeStage({
    stage,
    getOwner: () => (owner() && display.isTrackReady() ? String(session.mine) : null),
    send: (event) => fence.run(() => send(event, { focus: false }), event),
    onError: (error) => announce(fence.recover() ? say("home-gui.the_page_may_have_another_size_than_its") : error?.why ? error.message : say("home-gui.the_page_keeps_its_size_for_now")),
  });

  const input = new AbortController();
  const listen = (target, type, act) => target.addEventListener(type, act, { signal: input.signal });

  // The keyboard of a phone and writing aids write into the field instead of
  // pressing keys. A finished word goes to the page as one text.
  function ready() {
    keyboard.value = GUARD;
    keyboard.setSelectionRange(1, 1);
  }
  function written() {
    const value = keyboard.value;
    ready();
    if (value === GUARD) return;
    const lines = value.replaceAll(GUARD, "").split("\n");
    const deeds = value.includes(GUARD) || lines.join("") ? [] : [{ type: "key", key: "Backspace" }];
    lines.forEach((line, at) => {
      if (at > 0) deeds.push({ type: "key", key: "Enter" });
      if (line) deeds.push({ type: "paste_text", text: line });
    });
    for (const deed of deeds) send(deed).catch((error) => announce(plain(error), { sticky: true }));
  }
  listen(keyboard, "focus", ready);
  listen(keyboard, "input", (event) => { if (!event.isComposing) written(); });
  listen(keyboard, "compositionend", written);

  bindInput({
    copyRemoteClipboardToHost: clipboard.copyRemoteClipboardToHost,
    friendlyOpenError: plain,
    getCurrentPage: () => (owner() ? { page_id: String(session.mine) } : null),
    getInputOwner: owner,
    sameInputOwner: same,
    getCurrentView: () => view,
    inputBlocked: () => fence.blocked(),
    keyboardCapture: keyboard,
    pasteHostClipboardIntoRemote: clipboard.pasteHostClipboardIntoRemote,
    remoteVideo: video,
    renderPanel: stage,
    releaseDragButton: (event, of) => {
      if (!same(owner(), of) || !display.inputChannelOpen()) return;
      display.sendInputMessages(encode(event));
      noteSent();
    },
    sendBrowserInput: send,
    showStatus: announce,
    streamsPointerDrag: () => transport === "datachannel" && protocol === "selkies_v1",
    unlockRemoteAudioFromGesture: () => display.unlockAudioFromGesture(),
    keyScope: stage,
    takesText: true,
    signal: input.signal,
  });
  listen(video, "pointerdown", () => {
    if (again.className.endsWith("service-display-aside")) again.hidden = true;
  });
  listen(stage, "focusin", () => onActive(true));
  listen(stage, "focusout", (event) => { if (!stage.contains(event.relatedTarget)) onActive(false); });

  announce(say("home-gui.connecting"), { sticky: true });
  void connect();

  return {
    focus: () => keyboard.focus({ preventScroll: true }),
    name: (text) => keyboard.setAttribute("aria-label", text),
    detach() {
      if (!attached) return;
      attached = false;
      turn += 1;
      session = null;
      clearTimeout(noteTimer);
      input.abort();
      abort.abort();
      resize.stop();
      clipboard.teardownRemoteClipboard();
      display.close();
      stage.remove();
    },
  };
}
