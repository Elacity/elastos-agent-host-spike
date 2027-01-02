// A moving picture with its sound and its keys. Pictures come one after the
// other through one request; each stands behind its length.
import "../words.js";
import { icon } from "./icons.js";
import { focusedBy, make } from "./words.js";

const KINDS = ["rgba8", "rgb565", "image/jpeg", "image/webp", "image/png"];

/** The messages in a stream of bytes, whole. */
export function createReader() {
  let rest = new Uint8Array(0);
  return (piece) => {
    const all = new Uint8Array(rest.length + piece.length);
    all.set(rest);
    all.set(piece, rest.length);
    const found = [];
    let at = 0;
    while (all.length - at >= 4) {
      const length = new DataView(all.buffer, at).getUint32(0);
      if (all.length - at - 4 < length) break;
      if (length > 0) found.push(all.subarray(at + 4, at + 4 + length));
      at += 4 + length;
    }
    rest = all.slice(at);
    return found;
  };
}

/** Two bytes a point become the four that a canvas takes. */
export function fromRgb565(data, points) {
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const out = new Uint8ClampedArray(points * 4);
  for (let at = 0; at < points; at += 1) {
    const value = view.getUint16(at * 2, true);
    out[at * 4] = ((value >> 11) * 255 + 15) / 31;
    out[at * 4 + 1] = (((value >> 5) & 63) * 255 + 31) / 63;
    out[at * 4 + 2] = ((value & 31) * 255 + 15) / 31;
    out[at * 4 + 3] = 255;
  }
  return out;
}

export function readPicture(message) {
  const view = new DataView(message.buffer, message.byteOffset, message.byteLength);
  return {
    kind: KINDS[message[1]],
    x: view.getUint16(2), y: view.getUint16(4), width: view.getUint16(6), height: view.getUint16(8),
    data: message.subarray(10),
  };
}

const PAD_KEYS = {
  ArrowUp: 12, ArrowDown: 13, ArrowLeft: 14, ArrowRight: 15,
  KeyX: 0, KeyZ: 1, KeyS: 2, KeyA: 3, KeyQ: 4, KeyW: 5, ShiftRight: 8, Enter: 9,
};

const INPUT = { keys: 1, text: 2, pointer: 4, pad: 8 };

export function createSurface(tools) {
  const root = make("div", "s-surface");
  const stage = make("div", "s-stage");
  const canvas = make("canvas", "", { role: "application", tabindex: "0" });
  const words = make("textarea", "s-surface-words", { "aria-hidden": "true", tabindex: "-1", autocapitalize: "off", autocomplete: "off", spellcheck: "false" });
  const mute = make("button", "s-mute", { type: "button" });
  const fill = make("button", "s-fill", { type: "button" });
  const show = make("button", "s-show-pad", { type: "button" });
  const buttons = make("div", "s-pad");
  const hint = make("p", "s-surface-hint");
  hint.textContent = say("home-gui.press_f6_to_leave");
  // A phone has no F6, so a finger gets a button that does the same.
  const out = make("button", "s-button s-out", { type: "button" });
  out.textContent = say("home-gui.leave_the_picture");
  const still = make("p", "s-still");
  still.textContent = say("home-gui.this_picture_stands_still_press_it");
  still.hidden = true;
  stage.append(canvas, words, mute, fill, show, still);
  root.append(stage, buttons, hint, out);
  const context = canvas.getContext("2d", { desynchronized: true });
  let id = "";
  let surface = null;
  let listening = null;
  let active = false;
  let sound = null;
  let playedTo = 0;
  let quiet = false;
  let padNow = 0;
  let padWas = "";
  let padLoop = 0;
  // Keys that the app believes are down.
  const held = new Map();
  // Whether the person asked for the buttons or sent them away.
  let asked = null;
  const finger = matchMedia("(pointer: coarse)");
  const upright = matchMedia("(orientation: portrait)");
  const hears = (what) => (surface?.inputs & INPUT[what]) !== 0;

  async function draw({ kind, x, y, width, height, data }, signal) {
    if (kind === "rgba8" || kind === "rgb565") {
      const points = kind === "rgba8"
        ? new Uint8ClampedArray(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength))
        : fromRgb565(data, width * height);
      context.putImageData(new ImageData(points, width, height), x, y);
      return;
    }
    const picture = await createImageBitmap(new Blob([data], { type: kind }));
    // It stopped meanwhile, and what is there now is newer.
    if (!signal.aborted) context.drawImage(picture, x, y);
    picture.close();
  }

  function play(message) {
    if (!sound || quiet || sound.state !== "running") return;
    const channels = message[1];
    const rate = new DataView(message.buffer, message.byteOffset).getUint32(2);
    const samples = message.subarray(6);
    const view = new DataView(samples.buffer, samples.byteOffset, samples.byteLength);
    const frames = samples.byteLength / (2 * channels);
    const buffer = sound.createBuffer(channels, frames, rate);
    for (let channel = 0; channel < channels; channel += 1) {
      const out = buffer.getChannelData(channel);
      for (let at = 0; at < frames; at += 1) out[at] = view.getInt16((at * channels + channel) * 2, true) / 32768;
    }
    const source = sound.createBufferSource();
    source.buffer = buffer;
    source.connect(sound.destination);
    // A small head start covers the unevenness of the way here.
    const start = Math.max(playedTo, sound.currentTime + (playedTo < sound.currentTime ? 0.040 : 0));
    source.start(start);
    playedTo = start + buffer.duration;
  }

  // Whether the picture moves. The windows of a page share the lines to Home.
  const place = tools.moving.join((on) => {
    if (on) void listen();
    else hush();
    paintStill();
  });
  const isHeard = () => Boolean(surface?.sound && sound && sound.state === "running" && !quiet);
  /** The window in front comes first, then what the person hears, also from a
      window that is put away, then what they see. */
  function askForPlace() {
    const { visible, front } = tools.seen();
    place.rank(!surface ? 0 : front ? 3 : isHeard() ? 2 : visible ? 1 : 0);
    paintStill();
    if (visible && front && hears("pad")) padLoop ||= requestAnimationFrame(readPads);
    else {
      cancelAnimationFrame(padLoop);
      padLoop = 0;
    }
  }
  function paintStill() {
    still.hidden = !surface || listening !== null || !tools.seen().visible;
  }
  function hush() {
    listening?.abort();
    listening = null;
  }

  async function listen() {
    hush();
    const own = new AbortController();
    listening = own;
    while (!own.signal.aborted) {
      try {
        const answer = await tools.media(id, own.signal);
        const read = createReader();
        const pieces = answer.body.getReader();
        for (;;) {
          const { done, value } = await pieces.read();
          if (done) break;
          for (const message of read(value)) {
            if (own.signal.aborted) return;
            if (message[0] === 1) await draw(readPicture(message), own.signal);
            else if (message[0] === 2) play(message);
          }
        }
      } catch (error) {
        if (own.signal.aborted) return;
        if (error.status === 404 || error.status === 410) {
          // The next word of the app about it begins anew.
          if (listening === own) listening = null;
          return;
        }
      }
      await new Promise((resolve) => setTimeout(resolve, 500));
    }
  }

  function wake() {
    if (!surface?.sound || sound) {
      sound?.resume?.();
      return;
    }
    // A browser lets sound begin with something the person did.
    sound = new AudioContext();
    // It may be allowed a little later than now.
    sound.addEventListener("statechange", askForPlace);
    paintMute();
  }

  function paintMute() {
    mute.hidden = !surface?.sound;
    mute.replaceChildren(icon(quiet ? "mute" : "volume"));
    mute.setAttribute("aria-label", quiet ? say("home-gui.sound_on") : say("home-gui.sound_off"));
    mute.setAttribute("aria-pressed", String(quiet));
  }
  mute.addEventListener("click", () => {
    quiet = !quiet;
    wake();
    paintMute();
    askForPlace();
  });

  // -- the whole display ---------------------------------------------------

  const fills = () => stage.matches(":fullscreen");
  function paintFill() {
    fill.hidden = !document.fullscreenEnabled || !(hears("keys") || hears("pad"));
    fill.textContent = fills() ? "\u2921" : "\u2922";
    const label = fills() ? say("home-gui.leave_the_whole_display") : say("home-gui.fill_the_display");
    fill.setAttribute("aria-label", label);
    fill.title = label;
    fill.setAttribute("aria-pressed", String(fills()));
  }
  fill.addEventListener("click", () => {
    wake();
    // A browser that says no leaves the picture where it is.
    const done = fills() ? document.exitFullscreen() : stage.requestFullscreen();
    done.catch(() => {}).finally(() => canvas.focus({ preventScroll: true }));
  });
  const filled = () => {
    paintFill();
    // A picture that fills the display shows nothing beside it, so its buttons come along.
    if (fills()) stage.append(buttons);
    else stage.after(buttons);
    paintPad();
  };
  document.addEventListener("fullscreenchange", filled);

  const key = (event, down) => {
    const code = event.code || event.key;
    // What went down in another window goes up there.
    if (!down && !held.delete(code)) return;
    if (down) held.set(code, true);
    const text = down && event.key.length === 1 && !event.ctrlKey && !event.metaKey ? event.key : "";
    tools.did({ key: [id, { code, text, down, repeated: event.repeat }] });
  };
  const leave = (backwards) => {
    if (fills()) document.exitFullscreen().catch(() => {});
    tools.leave(root, backwards);
  };
  // The picture has the keyboard until the press is through.
  out.addEventListener("mousedown", (event) => event.preventDefault());
  out.addEventListener("click", () => leave(false));
  const homeKeys = (event) => event.key === "F6"
    || ((event.ctrlKey || event.metaKey) && ["Tab", "w", "t", "n", "q"].includes(event.key.length === 1 ? event.key.toLowerCase() : event.key));

  canvas.addEventListener("keydown", (event) => {
    if (homeKeys(event)) {
      if (event.key === "F6") {
        event.preventDefault();
        leave(event.shiftKey);
      }
      return;
    }
    if (hears("pad") && !hears("keys") && event.code in PAD_KEYS) {
      padNow |= 1 << PAD_KEYS[event.code];
      tellPad();
    } else if (!hears("keys")) return;
    else key(event, true);
    event.preventDefault();
    event.stopPropagation();
  });
  canvas.addEventListener("keyup", (event) => {
    if (homeKeys(event)) return;
    if (hears("pad") && !hears("keys") && event.code in PAD_KEYS) {
      padNow &= ~(1 << PAD_KEYS[event.code]);
      tellPad();
    } else if (hears("keys")) key(event, false);
  });
  words.addEventListener("beforeinput", (event) => {
    // A finished word of a writing aid, or a key of a phone.
    if (event.inputType === "deleteContentBackward") {
      for (const down of [true, false]) tools.did({ key: [id, { code: "Backspace", text: "", down, repeated: false }] });
    } else if (event.inputType === "insertLineBreak") {
      for (const down of [true, false]) tools.did({ key: [id, { code: "Enter", text: "", down, repeated: false }] });
    } else if (event.data && !event.isComposing) {
      tools.did({ key: [id, { code: "", text: event.data, down: true, repeated: false }] });
    }
  });
  words.addEventListener("input", () => { if (!words.dataset.composing) words.value = ""; });
  words.addEventListener("compositionstart", () => { words.dataset.composing = "yes"; });
  words.addEventListener("compositionend", (event) => {
    delete words.dataset.composing;
    if (event.data) tools.did({ key: [id, { code: "", text: event.data, down: true, repeated: false }] });
    words.value = "";
  });

  const inside = (event) => {
    const box = canvas.getBoundingClientRect();
    // On the whole display the picture keeps its shape, with room beside it.
    const each = Math.min(box.width / surface.width, box.height / surface.height);
    const place = (at, start, length, whole) =>
      Math.max(0, Math.min(whole - 1, Math.floor((at - start - (length - whole * each) / 2) / each)));
    return {
      x: place(event.clientX, box.left, box.width, surface.width),
      y: place(event.clientY, box.top, box.height, surface.height),
    };
  };
  const point = (event, kind, wheel = [0, 0]) => {
    if (!hears("pointer")) return;
    tools.did({ pointer: [id, {
      kind, ...inside(event), buttons: event.buttons & 255,
      wheel_x: Math.round(wheel[0]), wheel_y: Math.round(wheel[1]),
    }] });
  };
  canvas.addEventListener("pointerdown", (event) => {
    wake();
    canvas.focus({ preventScroll: true });
    if (hears("text") && event.pointerType === "touch") words.focus({ preventScroll: true });
    if (hears("pointer")) canvas.setPointerCapture(event.pointerId);
    point(event, "down");
  });
  canvas.addEventListener("pointermove", (event) => point(event, "move"));
  canvas.addEventListener("pointerup", (event) => point(event, "up"));
  canvas.addEventListener("pointerleave", (event) => point(event, "leave"));
  canvas.addEventListener("wheel", (event) => {
    if (!hears("pointer")) return;
    event.preventDefault();
    const lines = event.deltaMode === 1 ? 16 : 1;
    point(event, "wheel", [event.deltaX * lines, event.deltaY * lines]);
  }, { passive: false });
  canvas.addEventListener("contextmenu", (event) => { if (hears("pointer")) event.preventDefault(); });

  function turn(on) {
    if (active === on) return;
    active = on;
    root.classList.toggle("s-surface-active", on);
    // Whoever goes away with a key down lets go of it here.
    for (const code of on ? [] : held.keys()) tools.did({ key: [id, { code, text: "", down: false, repeated: false }] });
    if (!on) held.clear();
    if (!on && padNow) {
      padNow = 0;
      tellPad();
    }
    tools.did({ surface_active: [id, on] }).catch(() => {});
  }
  for (const node of [canvas, words]) {
    node.addEventListener("focus", () => {
      wake();
      turn(true);
    });
    node.addEventListener("blur", () => setTimeout(() => turn([canvas, words].includes(focusedBy(canvas)))));
  }

  // -- game pads -----------------------------------------------------------

  /* The buttons are there for a finger, and for a mouse when it asks. They lie
     under the picture, or beside it on a phone that is turned. */
  function paintPad() {
    const shown = asked ?? finger.matches;
    show.hidden = !hears("pad");
    show.replaceChildren(icon("game"));
    const label = shown ? say("home-gui.hide_the_buttons") : say("home-gui.show_the_buttons");
    show.setAttribute("aria-label", label);
    show.title = label;
    show.setAttribute("aria-pressed", String(shown));
    buttons.hidden = !hears("pad") || !shown;
    buttons.classList.toggle("s-below", !fills() && (upright.matches || !finger.matches));
  }
  show.addEventListener("click", () => {
    asked = buttons.hidden;
    paintPad();
    canvas.focus({ preventScroll: true });
  });
  function paintLeave() {
    hint.hidden = finger.matches;
    out.hidden = !finger.matches;
    canvas.setAttribute("aria-description", (finger.matches ? out : hint).textContent);
  }
  paintLeave();
  finger.addEventListener("change", paintLeave);
  for (const media of [finger, upright]) media.addEventListener("change", paintPad);

  function tellPad(axes = [0, 0, 0, 0], buttonsNow = 0) {
    const side = (value) => Math.round(Math.max(-1, Math.min(1, value || 0)) * 32767);
    const state = {
      buttons: (padNow | buttonsNow) >>> 0,
      left_x: side(axes[0]), left_y: side(axes[1]), right_x: side(axes[2]), right_y: side(axes[3]),
    };
    const name = JSON.stringify(state);
    if (name === padWas) return;
    padWas = name;
    tools.did({ pad: [id, state] });
  }
  function readPads() {
    padLoop = requestAnimationFrame(readPads);
    if (!active && !buttons.matches(":not([hidden])")) return;
    const pad = [...(navigator.getGamepads?.() || [])].find(Boolean);
    if (!pad) return;
    let now = 0;
    pad.buttons.slice(0, 32).forEach((button, at) => { if (button.pressed) now |= 1 << at; });
    tellPad(pad.axes.map((axis) => Math.abs(axis) < 0.080 ? 0 : axis), now);
  }

  const TOUCH = [
    ["up", 12, "up"], ["left", 14, "back"], ["right", 15, "forward"], ["down", 13, "down"],
    ["a", 0, "A"], ["b", 1, "B"], ["l", 4, "L"], ["r", 5, "R"], ["select", 8, "Select"], ["start", 9, "Start"],
  ];
  for (const [name, bit, face] of TOUCH) {
    const button = make("button", `s-pad-button s-pad-${name}`, { type: "button", "aria-label": name });
    button.append(["up", "back", "forward", "down"].includes(face) ? icon(face) : face);
    const press = (down) => (event) => {
      event.preventDefault();
      wake();
      if (down) padNow |= 1 << bit;
      else padNow &= ~(1 << bit);
      button.classList.toggle("s-down", down);
      tellPad();
    };
    button.addEventListener("pointerdown", press(true));
    for (const end of ["pointerup", "pointercancel", "pointerleave"]) button.addEventListener(end, press(false));
    button.addEventListener("contextmenu", (event) => event.preventDefault());
    // Whoever goes from button to button with the keyboard holds them with it.
    const own = (event) => [" ", "Enter"].includes(event.key);
    button.addEventListener("keydown", (event) => { if (own(event)) press(true)(event); });
    button.addEventListener("keyup", (event) => { if (own(event)) press(false)(event); });
    button.addEventListener("blur", press(false));
    buttons.append(button);
  }

  return {
    root,
    focus: () => canvas.focus({ preventScroll: true }),
    set(element, next) {
      id = element.id;
      if (!surface || surface.width !== next.width || surface.height !== next.height) {
        canvas.width = next.width;
        canvas.height = next.height;
        stage.style.aspectRatio = `${next.width} / ${next.height}`;
        // As large as the window has room for, and never out of shape.
        stage.style.width = `min(100%, calc(72cqh * ${next.width / next.height}))`;
        // Few points are shown as sharp squares, many are smoothed.
        canvas.classList.toggle("s-sharp", next.width <= 512);
      }
      surface = next;
      canvas.setAttribute("aria-label", next.label);
      canvas.style.touchAction = hears("pointer") ? "none" : "auto";
      paintMute();
      paintFill();
      paintPad();
      askForPlace();
      if (place.on() && !listening) void listen();
    },
    seen: askForPlace,
    gone() {
      surface = null;
      place.leave();
      hush();
      cancelAnimationFrame(padLoop);
      document.removeEventListener("fullscreenchange", filled);
      finger.removeEventListener("change", paintLeave);
      for (const media of [finger, upright]) media.removeEventListener("change", paintPad);
      sound?.close?.();
    },
  };
}
