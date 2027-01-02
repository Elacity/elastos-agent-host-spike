// Home owns the device controls. The app receives the same file grants or
// field edits as it does from a picker or keyboard.
import { askPerson } from "./sheet.js";
import { bodyOf, make, voiceLanguage } from "./words.js";

/** Only the files the person pasted. A normal paste stays with the field. */
export function pastedFiles(event) {
  const data = event.clipboardData;
  const files = [...(data?.files || [])];
  if (files.length) return files;
  return [...(data?.items || [])].filter((item) => item.kind === "file")
    .map((item) => item.getAsFile()).filter(Boolean);
}

/** The width belongs to this Library window, even if it draws its split again. */
export function libraryDivider() {
  let width = 220;
  return (node) => {
    const handle = make("div", "s-divider", {
      role: "separator", tabindex: "0", "aria-label": say("home-gui.resize_sidebar"),
      "aria-orientation": "vertical", "aria-valuemin": "180", "aria-valuemax": "320",
    });
    const size = (next) => {
      width = Math.max(180, Math.min(320, Math.round(next)));
      node.style.setProperty("--s-side-width", width + "px");
      handle.setAttribute("aria-valuenow", String(width));
    };
    size(width);
    let drag = null;
    handle.addEventListener("pointerdown", (event) => {
      if (drag || event.button !== 0) return;
      event.preventDefault();
      handle.focus({ preventScroll: true });
      handle.setPointerCapture(event.pointerId);
      drag = { id: event.pointerId, x: event.clientX, width };
    });
    handle.addEventListener("pointermove", (event) => {
      if (drag && drag.id === event.pointerId) {
        size(drag.width + elastosWords.along(event.clientX - drag.x));
      }
    });
    for (const kind of ["pointerup", "pointercancel", "lostpointercapture"]) {
      handle.addEventListener(kind, (event) => {
        if (drag?.id === event.pointerId) drag = null;
      });
    }
    handle.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      size(width + elastosWords.along(event.key === "ArrowLeft" ? -16 : 16));
    });
    node.append(handle);
  };
}

/** A microphone belongs to one question. A late permission or transcript can
    never start it again after that question has gone. */
export function dictation(node, input, tools, report) {
  // A page of an app in a frame of its own gets no microphone.
  if (globalThis.parent !== globalThis && globalThis.origin === "null") return;
  const status = make("p", "s-hint", { role: "status" });
  const unavailable = say("home-gui.dictation_unavailable");
  const Speech = globalThis.SpeechRecognition || globalThis.webkitSpeechRecognition;
  const policy = document.permissionsPolicy || document.featurePolicy;
  if (!Speech || !navigator.mediaDevices?.getUserMedia || policy?.allowsFeature?.("microphone") !== true) {
    status.textContent = unavailable;
    node.append(status);
    return;
  }
  const button = make("button", "s-button s-dictate", { type: "button" });
  node.append(button, status);
  let session;
  function show(text = "") {
    button.textContent = session ? say("assistant.stop_dictation") : say("home-gui.dictate");
    button.setAttribute("aria-pressed", String(!!session));
    status.textContent = text;
    status.hidden = !text;
  }
  function stop(text) {
    const old = session;
    session = null;
    old?.request.abort();
    if (old?.voice) {
      try { old.voice.abort(); } catch { /* The browser already ended capture. */ }
    }
    show(text);
  }
  show();
  const here = () => tools.seen().front && !document.hidden && input.isConnected && !input.disabled;
  button.addEventListener("click", async () => {
    if (session) return stop();
    if (!here()) return;
    const own = { request: new AbortController(), earlier: [] };
    session = own;
    show();
    const yes = await askPerson({
      title: say("home-gui.dictate_question"), yes: say("home-gui.use_microphone"),
      text: say("home-gui.dictation_privacy"),
    }, { app: say("home-gui.assistant"), over: own.request.signal, layers: tools.layers });
    if (session !== own) return;
    if (!yes || !here()) return stop();
    show(say("assistant.requesting_microphone_permission"));
    const refused = say("home-gui.microphone_unavailable");
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      // Speech recognition manages its own capture.
      for (const track of stream.getTracks()) track.stop();
      if (session !== own) return;
      if (!here()) return stop();
      const voice = new Speech();
      own.voice = voice;
      voice.lang = voiceLanguage(navigator.language);
      voice.continuous = true;
      voice.onstart = () => { if (session === own) show(say("home-gui.listening")); };
      voice.onresult = (event) => {
        if (session !== own) return;
        if (!here()) return stop();
        const words = [];
        for (let i = event.resultIndex; i < event.results.length; i++) {
          const row = event.results[i];
          if (row.isFinal) words.push(row[0].transcript.trim());
        }
        const text = words.join(" ").trim();
        if (!text) return;
        input.value += (input.value && !/\s$/.test(input.value) ? " " : "") + text;
        input.dispatchEvent(new Event("input", { bubbles: true }));
        report();
      };
      voice.onerror = (event) => {
        if (session === own) stop(["not-allowed", "audio-capture"].includes(event.error) ? refused : unavailable);
      };
      voice.onend = () => {
        if (session !== own) return;
        own.voice = null;
        stop();
      };
      voice.start();
    } catch {
      if (session === own) stop(own.voice ? unavailable : refused);
    }
  });
  return {
    // A typed reply can precede its view. Bound the history if views stall.
    reported(previous) {
      if (!session || previous == null) return;
      session.earlier.push(previous);
      if (session.earlier.length > 64) session.earlier.shift();
    },
    earlier(value, app) {
      const drafts = session?.earlier;
      if (!drafts?.length) return false;
      if (value === input.value) {
        drafts.length = 0;
        return false;
      }
      const at = drafts.indexOf(value);
      if (at > 0) drafts.splice(0, at);
      return at >= 0 || value === app;
    },
    stop: () => { if (session) stop(); },
    check: () => {
      button.disabled = input.disabled;
      if (session && !here()) stop();
    },
  };
}

/** Only this window knows which request belongs to its last edit. The receipt
    orders it against views, even if two pages sent exactly the same words. */
export function inputTurns(nodes, formOf) {
  const waiting = new Map();

  // A form is one snapshot. While one field has a draft or an outstanding
  // send, keep its siblings together with it. Still update labels and limits.
  function busyForms() {
    const busy = new Set();
    for (const [id, node] of nodes) {
      if (node.pending || node.dirty?.()) busy.add(formOf(id) || id);
    }
    return busy;
  }

  function resume() {
    if (!waiting.size) return;
    const busy = busyForms();
    for (const [node, revision] of waiting) {
      const { element } = node;
      if (busy.has(formOf(element.id) || element.id)) continue;
      waiting.delete(node);
      if (revision < node.accepted) continue;
      node.set(bodyOf(element), element, false, revision);
    }
  }

  function sent(what, request) {
    const control = what.typed || what.toggled || what.chosen || what.slid || what.page_shown || what.rows_chosen;
    const ids = control ? [control[0]] : what.form_sent?.[1].map(item => item.id);
    if (!ids) return request;
    const group = ids.map(id => nodes.get(id)).filter(Boolean);
    for (const node of group) node.pending = request;
    function finish(answer) {
      for (const node of group) {
        if (answer?.revision != null) node.accepted = Math.max(node.accepted ?? 0, answer.revision);
        if (node.pending === request) node.pending = null;
      }
      // Let the control record success or restore its last value first.
      queueMicrotask(resume);
    }
    request.then(finish, () => finish());
    return request;
  }

  return {
    sent, resume,
    forget(node) { waiting.delete(node); },
    drawing(revision) {
      if (revision == null) return () => false;
      let busy;
      return node => {
        if (node.fresh || (!node.value && !node.pending && node.accepted == null)) return false;
        const id = node.element.id;
        if (revision < node.accepted) return true;
        busy ??= busyForms();
        if (!busy.has(formOf(id) || id)) {
          waiting.delete(node);
          return false;
        }
        waiting.set(node, revision);
        return true;
      };
    },
  };
}
