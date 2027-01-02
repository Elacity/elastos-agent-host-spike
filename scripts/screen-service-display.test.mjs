import { withBrowserLaunchRecovery } from "./lib/browser-launch-recovery.mjs";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import test, { after, before } from "node:test";
import { fileURLToPath } from "node:url";

// Home's side of a moving picture in a real page. A stand-in takes the place of
// the video connection; what goes to the service and what the person sees is
// the module's own.
const require = createRequire(new URL("../elastos/tools/browser-playwright-engine/package.json", import.meta.url));
const { chromium } = withBrowserLaunchRecovery(
  require(process.env.PLAYWRIGHT_MODULE || process.env.ELASTOS_PLAYWRIGHT_MODULE || "playwright"));
const HOME = new URL("../capsules/home/browser/", import.meta.url);

let browser;
before(async () => { browser = await chromium.launch({ headless: true }); });
after(() => browser?.close());

async function open(t, { answers = "", touch = false, retryMs = [20, 20] } = {}) {
  const context = await browser.newContext(touch ? { hasTouch: true, isMobile: true, viewport: { width: 390, height: 700 } } : { viewport: { width: 1000, height: 700 } });
  t.after(() => context.close());
  const page = await context.newPage();
  const problems = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  t.after(() => assert.deepEqual(problems, []));
  await page.route("http://home.test/**", async (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname === "/") {
      return route.fulfill({ contentType: "text/html", body: `<!doctype html><title>Home</title><meta name="viewport" content="width=device-width">
        <link rel="stylesheet" href="/apps/home/elastos-ui.css"><style>body{margin:0} #surface{position:absolute;inset:60px 0 0 0}</style>
        <input id="other" aria-label="Another app"><div id="surface"></div>` });
    }
    const path = fileURLToPath(new URL(pathname.replace("/apps/home/", ""), HOME));
    const type = pathname.endsWith(".css") ? "text/css" : pathname.endsWith(".js") ? "text/javascript" : "application/octet-stream";
    return route.fulfill({ contentType: type, body: await readFile(path) });
  });
  await page.goto("http://home.test/");
  await page.evaluate(async ({ answers, retryMs }) => {
    const { attachServiceDisplay } = await import("/apps/home/gui/screen/service-display.js");
    const { selkiesMessagesForInput } = await import("/apps/home/gui/screen/browser-input.js");
    window.direct = selkiesMessagesForInput;
    Object.assign(window, { asked: [], channel: [], connects: 0, closes: 0, active: [], ended: 0, copied: [], open: true, answer: () => null });
    // eslint-disable-next-line no-new-func
    if (answers) window.answer = new Function("message", answers);
    const refusal = (why, text) => Object.assign(new Error(text), { why });
    window.refusal = refusal;
    window.display = attachServiceDisplay({
      host: document.querySelector("#surface"), label: "Website", retryMs,
      ask: async (message) => {
        window.asked.push(message);
        const own = await window.answer(message);
        if (own) return own;
        if (message.type === "connect") return { display: { width: 800, height: 600, input: "datachannel", input_protocol: "selkies_v1" }, page: {} };
        if (message.event?.type === "resize") {
          window.pictureOf(message.event);
          return { accepted: true, width: message.event.width, height: message.event.height };
        }
        return { accepted: true };
      },
      writeText: async (text) => {
        if (window.copyRefused) throw new Error("no press");
        window.copied.push(text);
      },
      onActive: (on) => window.active.push(on),
      onEnded: () => { window.ended += 1; },
      createDisplay: (parts) => {
        window.parts = parts;
        let ready = false;
        const canvas = document.createElement("canvas");
        window.pictureOf = ({ width, height }) => Object.assign(canvas, { width, height });
        setInterval(() => canvas.getContext("2d")?.fillRect(0, 0, 9, 9), 30);
        return {
          connect: async (session) => {
            window.connects += 1;
            parts.setDisplayInput(session.input, session.input_protocol);
            ready = true;
            window.pictureOf(session);
            parts.remoteVideo.srcObject = canvas.captureStream(30);
            parts.remoteVideo.hidden = false;
            parts.renderEmpty.hidden = true;
            parts.setActiveBrowserPage();
          },
          close: () => { window.closes += 1; ready = false; },
          isTrackReady: () => ready,
          inputChannelOpen: () => window.open,
          inputBufferedAmount: () => 0,
          lastInputDrainAt: () => Date.now(),
          currentInputChannelGeneration: () => 1,
          sendInputMessages: (messages) => window.channel.push(...messages),
          unlockAudioFromGesture: () => {},
        };
      },
    });
  }, { answers, retryMs });
  const until = (read, label) => page.waitForFunction(read, null, { timeout: 10_000 }).catch(() => { throw new Error(label); });
  await until(() => window.asked.length > 0, "the first question");
  const events = () => page.evaluate(() => window.asked.filter((message) => message.type === "input").map((message) => message.event));
  const deeds = async () => (await events()).filter((event) => event.type !== "resize");
  return { page, until, events, deeds };
}

const note = (page) => page.locator(".service-display-note");

test("a word about a lost sound leaves the page free, and its button can be reached", async (t) => {
  const { page, until } = await open(t);
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => window.parts.onSoundLost());
  const again = page.getByRole("button", { name: "Try the sound again" });
  await again.waitFor();
  assert.equal(await note(page).textContent(), "There is no sound for this page.");
  const [stage, button, word] = await Promise.all([page.locator(".service-display"), again, note(page)].map((it) => it.boundingBox()));
  assert.ok(button.y > stage.y + stage.height / 2 && button.y + button.height <= word.y, "the button is above the word, both at the foot of the page");
  assert.ok(word.y + word.height <= stage.y + stage.height);
  await page.mouse.click(stage.x + stage.width / 2, stage.y + stage.height / 2);
  await again.waitFor({ state: "hidden" });
  await page.evaluate(() => window.parts.onSoundLost());
  await again.click();
  await until(() => window.connects === 2, "the connection that the person asked for");
  await again.waitFor({ state: "hidden" });
});

test("the page follows its window, and clicks and keys reach it in their order", async (t) => {
  const { page, until, deeds } = await open(t);
  await until(() => window.asked.some(({ event }) => event?.type === "resize" && event.width === 1000 && event.height === 640), "the size");
  await until(() => document.querySelector("video").videoHeight === 640, "the picture in this size");
  // A fault of Home, older than this test: a click in the quarter of a second before Home has seen that size too is dropped.
  // These 300 ms go out again when Home keeps it.
  await page.evaluate(() => new Promise((seen) => setTimeout(seen, 300)));

  const box = await page.locator(".service-display").boundingBox();
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  await page.keyboard.type("Hi");
  await until(() => window.asked.filter((message) => message.event?.type === "paste_text").length === 2, "the letters");
  assert.deepEqual((await deeds()).map((event) => event.type === "click" ? "click" : event.text), ["click", "H", "i"]);
  await page.keyboard.press("Enter");
  await until(() => window.channel.length > 0, "a key without letters goes the direct way");
  assert.ok((await page.evaluate(() => window.channel)).length > 0);
  assert.equal((await page.evaluate(() => window.active)).at(-1), true);
});

test("another app's fields keep their keys and their paste", async (t) => {
  const { page, until, deeds } = await open(t);
  await until(() => window.connects === 1, "the picture");
  await page.locator("#other").focus();
  await page.keyboard.type("mine");
  await page.evaluate(() => {
    const event = new KeyboardEvent("keydown", { key: "v", code: "KeyV", ctrlKey: true, bubbles: true, cancelable: true });
    window.taken = !document.querySelector("#other").dispatchEvent(event);
  });
  assert.equal(await page.locator("#other").inputValue(), "mine");
  assert.equal(await page.evaluate(() => window.taken), false);
  assert.deepEqual(await deeds(), []);

  // The browser's own paste brings the text; Home asks for no right to read.
  await page.evaluate(() => {
    window.display.focus();
    const field = document.activeElement;
    const chord = new KeyboardEvent("keydown", { key: "v", code: "KeyV", ctrlKey: true, bubbles: true, cancelable: true });
    window.stopped = !field.dispatchEvent(chord);
    const clipboardData = new DataTransfer();
    clipboardData.setData("text/plain", "from another app");
    field.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
  });
  assert.equal(await page.evaluate(() => window.stopped), false, "the browser's own paste goes on");
  await until(() => window.asked.some((message) => message.event?.text === "from another app"), "the paste into the page");
  assert.equal((await deeds()).length, 1);
});

test("a copy from the page reaches Home's clipboard, and only after the person asked", async (t) => {
  const { page, until } = await open(t);
  await until(() => window.connects === 1, "the picture");
  // The answer is ready only when the person copied; nothing here waits for it.
  const say = () => page.evaluate(() => {
    void window.parts.handleRemoteInputChannelMessage({
      data: JSON.stringify({ type: "clipboard", data: { content: btoa("a sentence") } }),
    });
  });
  await say();
  assert.deepEqual(await page.evaluate(() => window.copied), []);
  await page.evaluate(() => window.display.focus());
  await page.keyboard.press("Control+c");
  await until(() => window.channel.some((message) => message.startsWith("cr")), "the question for the clipboard");
  await page.evaluate(() => { window.copyRefused = true; });
  await say();
  // This browser copies only in the moment of a press.
  const copy = page.getByRole("button", { name: "Copy the marked text" });
  await copy.waitFor();
  await page.evaluate(() => { window.copyRefused = false; });
  await copy.click();
  await until(() => window.copied.length === 1, "the copy");
  assert.deepEqual(await page.evaluate(() => window.copied), ["a sentence"]);
});

test("a phone's keyboard writes words, new lines and deletes", async (t) => {
  const { page, until, deeds } = await open(t, { touch: true });
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => {
    window.display.focus();
    const field = document.querySelector(".service-display-keyboard");
    const write = (change, name = "input", more = {}) => {
      change(field);
      field.dispatchEvent(new (name === "input" ? InputEvent : CompositionEvent)(name, { bubbles: true, ...more }));
    };
    write((at) => { at.value += "hel"; }, "input", { isComposing: true });
    write((at) => { at.value += "lo"; }, "compositionend");
    write((at) => { at.value += "world\n"; });
    write((at) => { at.value = ""; });
  });
  await until(() => window.asked.filter((message) => message.event?.type === "paste_text").length === 2, "the words");
  await until(() => window.channel.length >= 4, "the keys");
  assert.deepEqual((await deeds()).map((event) => event.text), ["hello", "world"]);
  const keys = await page.evaluate(() => ({ sent: window.channel, wanted: ["Enter", "Backspace"].flatMap((key) => window.direct({ type: "key", key }, { width: 800, height: 600 })) }));
  assert.deepEqual(keys.sent, keys.wanted);
});

test("a finger moves the page and a tap presses it", async (t) => {
  const { page, until, deeds } = await open(t, { touch: true });
  await until(() => window.connects === 1, "the picture");
  await until(() => document.querySelector("video").videoWidth === 390, "the picture in the phone's size");
  await page.waitForTimeout(300);
  await page.touchscreen.tap(100, 300);
  await until(() => window.asked.some((message) => message.event?.type === "click"), "the tap");
  assert.equal((await deeds()).length, 1);
  const session = await page.context().newCDPSession(page);
  const finger = (type, y) => session.send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x: 100, y }] });
  await finger("touchStart", 500);
  for (const y of [470, 430, 380]) await finger("touchMove", y);
  await finger("touchEnd", 380);
  await until(() => window.channel.length > 0, "the movement");
  assert.equal((await deeds()).length, 1, "a movement is no press");
});

test("a lost picture comes back, and after the last try the person decides", async (t) => {
  const { page, until } = await open(t);
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => window.parts.onRecoveryRequired("gone"));
  await until(() => window.connects === 2, "the picture again");
  await page.evaluate(() => {
    window.answer = (message) => { if (message.type === "connect") throw window.refusal("unavailable", "Not now."); return null; };
    window.parts.onRecoveryRequired("gone");
  });
  const again = page.getByRole("button", { name: "Try again" });
  await again.waitFor();
  assert.match(await note(page).textContent(), /did not come back/);
  await page.evaluate(() => { window.answer = () => null; });
  await again.click();
  await until(() => window.connects === 3, "the picture after the person's press");
  assert.equal(await again.isVisible(), false);
  assert.equal(await page.evaluate(() => window.ended), 0);
});

test("a picture that is over ends, and one that is shown elsewhere asks", async (t) => {
  const over = await open(t, { answers: `throw window.refusal("not_found", "This picture is over.")` });
  await over.until(() => window.ended === 1, "the end");
  assert.equal(await over.page.evaluate(() => window.connects), 0);

  const { page, until } = await open(t);
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => {
    let first = true;
    window.answer = (message) => {
      if (message.type !== "connect" || !first) return null;
      first = false;
      throw window.refusal("conflict", "This picture is shown in another window now.");
    };
    window.parts.onRecoveryRequired("taken");
  });
  await page.getByRole("button", { name: "Show it here" }).click();
  await until(() => window.connects === 2, "the picture here");
});

test("what was typed after a lost key does not follow it", async (t) => {
  const { page, until, deeds } = await open(t, { answers: `
    if (message.event?.text === "b") throw window.refusal("unavailable", "The page is away.");
    return message.event?.text === "a" ? new Promise((go) => { window.takeA = () => go({ accepted: true }); }) : null;` });
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => window.display.focus());
  await page.keyboard.type("abc");
  // Home's answer to the first key comes when all three are there.
  await page.evaluate(() => window.takeA());
  await until(() => /away/.test(document.querySelector(".service-display-note").textContent), "the word about it");
  assert.deepEqual((await deeds()).map((event) => event.text), ["a", "b"]);
  await page.keyboard.type("d");
  await until(() => window.asked.some((message) => message.event?.text === "d"), "the next key goes on");
});

test("nothing is left when the surface goes", async (t) => {
  const { page, until } = await open(t);
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => { window.display.focus(); window.display.detach(); window.display.detach(); });
  const before = await page.evaluate(() => window.asked.length);
  assert.equal(await page.locator("#surface > *").count(), 0);
  await page.setViewportSize({ width: 700, height: 500 });
  await page.locator("#other").focus();
  await page.keyboard.press("Control+v");
  await page.keyboard.type("x");
  await page.evaluate(() => { window.parts.onRecoveryRequired("late"); window.dispatchEvent(new Event("blur")); });
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => window.asked.length), before);
});

/** Two pictures of the service in one page, each in the tree of its window. */
async function openTwo(t, options) {
  const { page, until } = await open(t, options);
  await page.evaluate(async () => {
    window.display.detach();
    const { attachServiceDisplay } = await import("/apps/home/gui/screen/service-display.js");
    const style = new CSSStyleSheet();
    style.replaceSync(await (await fetch("/apps/home/gui/screen/service-display.css")).text());
    window.windows = {};
    for (const [name, left] of [["left", "0"], ["right", "50%"]]) {
      const place = document.createElement("div");
      place.id = name;
      place.style.cssText = `position:absolute;top:60px;bottom:0;width:50%;left:${left}`;
      document.body.append(place);
      const tree = place.appendChild(Object.assign(document.createElement("div"), { style: "height:100%" })).attachShadow({ mode: "open" });
      tree.adoptedStyleSheets = [style];
      const host = tree.appendChild(Object.assign(document.createElement("div"), { style: "height:100%" }));
      const own = window.windows[name] = { place, tree, asked: [], channel: [], active: [], connects: 0, closes: 0 };
      own.display = attachServiceDisplay({
        host, label: name, retryMs: [20], writeText: async () => {}, onActive: (on) => own.active.push(on),
        ask: async (message) => {
          own.asked.push(message);
          if (message.type === "connect") return { display: { width: 400, height: 300, input: "datachannel", input_protocol: "selkies_v1" }, page: {} };
          if (message.event?.type !== "resize") return { accepted: true };
          Object.assign(own.canvas, { width: message.event.width, height: message.event.height });
          return { accepted: true, width: message.event.width, height: message.event.height };
        },
        createDisplay: (parts) => {
          own.parts = parts;
          own.canvas = document.createElement("canvas");
          setInterval(() => own.canvas.getContext("2d")?.fillRect(0, 0, 9, 9), 30);
          let ready = false;
          return {
            connect: async (session) => {
              own.connects += 1;
              parts.setDisplayInput(session.input, session.input_protocol);
              ready = true;
              Object.assign(own.canvas, { width: 400, height: 300 });
              own.track = own.canvas.captureStream(30).getTracks()[0];
              parts.remoteVideo.srcObject = new MediaStream([own.track]);
              parts.remoteVideo.hidden = false;
              parts.setActiveBrowserPage();
            },
            close: () => { own.closes += 1; ready = false; own.track?.stop(); },
            isTrackReady: () => ready, inputChannelOpen: () => true, inputBufferedAmount: () => 0, lastInputDrainAt: () => Date.now(),
            currentInputChannelGeneration: () => 1, sendInputMessages: (messages) => own.channel.push(...messages), unlockAudioFromGesture: () => {},
          };
        },
      });
    }
  });
  await until(() => Object.values(window.windows).every((own) => own.connects === 1 && own.parts.remoteVideo.videoWidth > 0), "both pictures");
  const typed = (name) => page.evaluate((name) => window.windows[name].asked.filter((message) => message.event?.type === "paste_text").map((message) => message.event.text).join(""), name);
  const focus = (name) => page.evaluate((name) => window.windows[name].display.focus(), name);
  return { page, until, typed, focus };
}

for (const touch of [false, true]) {
  test(`two pictures beside each other, ${touch ? "on a phone" : "at a desk"}: keys, breaks and the end belong to one`, async (t) => {
    const { page, until, typed, focus } = await openTwo(t, { touch });
    await focus("left");
    await page.keyboard.type("ab");
    await focus("right");
    await page.keyboard.type("c");
    await until(() => window.windows.right.asked.some((message) => message.event?.text === "c"), "the letter on the right");
    assert.deepEqual([await typed("left"), await typed("right")], ["ab", "c"]);
    assert.deepEqual(await page.evaluate(() => [window.windows.left.active, window.windows.right.active]), [[true, false], [true]]);
    // Control goes down in one window and up in the other one.
    await focus("left");
    await page.keyboard.down("Control");
    await focus("right");
    await page.keyboard.up("Control");
    await focus("left");
    await page.keyboard.press("v");
    await until(() => window.windows.left.asked.some((message) => message.event?.text === "v"), "a plain V is a letter");

    await page.evaluate(() => window.windows.left.parts.onRecoveryRequired("gone"));
    await until(() => window.windows.left.connects === 2, "the left picture comes back");
    assert.equal(await page.evaluate(() => window.windows.right.connects), 1, "the right one never went");
    // Into another place of the desktop, as it is.
    await page.evaluate(() => {
      const { place } = window.windows.right;
      const other = Object.assign(document.createElement("div"), { style: "position:absolute;top:160px;bottom:0;right:0;width:30%" });
      document.body.append(other);
      other.append(place.firstElementChild);
    });
    await until(() => !window.windows.right.parts.remoteVideo.paused, "the picture goes on there");
    await until(() => window.windows.right.asked.at(-1).event?.type === "resize", "the page has the size of the new place");
    assert.equal(await page.evaluate(() => window.windows.right.connects), 1);

    await page.evaluate(() => window.windows.left.display.detach());
    await focus("right");
    await page.keyboard.type("d");
    await until(() => window.windows.right.asked.some((message) => message.event?.text === "d"), "the right one goes on");
    assert.deepEqual(await page.evaluate(() => Object.values(window.windows).map((own) => own.track.readyState)), ["ended", "live"], "a closed one shows and plays nothing");
    const before = await page.evaluate(() => window.windows.left.asked.length);
    await page.setViewportSize({ width: 700, height: 500 });
    await page.waitForTimeout(250);
    assert.equal(await page.evaluate(() => window.windows.left.asked.length), before);
  });
}

test("a mark that is being pulled ends when the person goes to another window", async (t) => {
  const { page, until, focus } = await openTwo(t, {});
  const box = await page.locator("#left .service-display").boundingBox();
  await page.waitForTimeout(300);
  await page.mouse.move(box.x + 50, box.y + 50);
  await page.mouse.down();
  await page.mouse.move(box.x + 120, box.y + 80, { steps: 4 });
  await until(() => window.windows.left.channel.some((message) => /^m,\d+,\d+,1,/.test(message)), "the button is down over there");
  await focus("right");
  await until(() => /^m,\d+,\d+,0,/.test(window.windows.left.channel.at(-1)), "and it is let go");
  await page.mouse.up();
  assert.deepEqual(await page.evaluate(() => window.windows.right.channel), []);
});

/** The real connection, to an engine in the same page that sends a picture and a sound. */
async function openWithSound(t, { refuses = false, only = "", phone = false } = {}) {
  const { page, until } = await open(t, { touch: phone });
  await page.evaluate(async ({ refuses, only }) => {
    window.display.detach();
    window.only = only;
    const sounds = window.sounds = [];
    window.Audio = class extends window.Audio { constructor() { super(); sounds.push(this); } };
    const Peer = window.RTCPeerConnection;
    window.RTCPeerConnection = class extends Peer { constructor(config) { super(config); (window.viewers ||= []).push(this); } };
    const { attachServiceDisplay } = await import("/apps/home/gui/screen/service-display.js");
    const canvas = Object.assign(document.createElement("canvas"), { width: 320, height: 200 });
    setInterval(() => { const at = canvas.getContext("2d"); at.fillStyle = `hsl(${Date.now() % 360} 80% 50%)`; at.fillRect(0, 0, 320, 200); }, 30);
    const speaker = new AudioContext().createMediaStreamDestination();
    const engine = window.engine = { peers: {}, turns: 0 };
    const offer = async (channel, track) => {
      const peer = engine.peers[channel] = new Peer();
      peer.addTrack(track, new MediaStream([track]));
      await peer.setLocalDescription();
      while (peer.iceGatheringState !== "complete") await new Promise((go) => setTimeout(go, 10));
      let { sdp } = peer.localDescription;
      // As Home sends it to its own computer: no other one gets there.
      if (window.only === "homes computer") sdp = sdp.replace(/^(a=candidate:\S+ \d+ \w+ \d+) \S+ \d+/gm, "$1 127.0.0.1 9");
      if (window.only === "h264" && channel === "video") sdp = sdp.replace(/^(a=rtpmap:\d+) (?!rtx|red|ulpfec|flexfec)[\w.-]+/gm, "$1 H264");
      return { schema: "elastos.browser.webrtc-offer/v1", type: "offer", sdp };
    };
    // Both ends of this turn have answered each other. A connection that is still being made is not one that breaks off.
    window.tried = (turn) => engine.turns === turn && window.viewers?.length === 2 * turn
      && Object.values(engine.peers).every((peer) => peer.remoteDescription && peer.signalingState === "stable");
    // The first of the two connections of a turn carries the picture.
    window.engineCut = () => {
      const picture = window.viewers.at(-2);
      for (const peer of Object.values(engine.peers)) peer.close();
      Object.defineProperty(picture, "connectionState", { value: "failed" });
      picture.dispatchEvent(new Event("connectionstatechange"));
    };
    window.display = attachServiceDisplay({
      host: document.querySelector("#surface"), label: "Website", retryMs: [20, 20, 20], writeText: async () => {},
      createDisplay: undefined,
      ask: async (message) => {
        if (message.type === "connect") {
          engine.turns += 1;
          return { page: { page_id: "page:one" }, display: {
            schema: "elastos.browser.display-session/v1", mode: "webrtc_remote_display", offerer: "engine", audio: true, width: 320, height: 200, ice_servers: [],
            initial_offer: await offer("video", canvas.captureStream(30).getVideoTracks()[0]), audio_offer: await offer("audio", speaker.stream.getAudioTracks()[0]),
          } };
        }
        if (message.type !== "signal") return { accepted: true };
        const { type, channel = "video", sdp } = message.signal;
        if (type === "answer") await engine.peers[channel].setRemoteDescription({ type, sdp });
        return { schema: "elastos.browser.webrtc-signal-ack/v1", type, accepted: true, candidates: [] };
      },
    });
    window.picture = document.querySelector(".service-display-picture");
    // Such a web browser also stops a picture that becomes audible.
    if (refuses) for (const media of [window.sounds[0], window.picture]) {
      media.play = async function () {
        if (this.muted) return HTMLMediaElement.prototype.play.call(this);
        this.pause();
        throw new DOMException("no press", "NotAllowedError");
      };
    }
    const known = RTCRtpReceiver.getCapabilities.bind(RTCRtpReceiver);
    RTCRtpReceiver.getCapabilities = (kind) => ({ ...known(kind), codecs: known(kind).codecs.filter((codec) => !/h264/i.test(codec.mimeType)) });
  }, { refuses, only });
  if (!only) await until(() => window.picture.videoWidth > 0 && !window.picture.hidden, "the first picture");
  return { page, until, audible: () => page.evaluate(() => !window.sounds[0].muted && !window.picture.muted) };
}
const waitsForAPress = "Press the page to hear its sound.";

test("a page says that its sound waits for a press, and after a cut the sound comes back by itself", async (t) => {
  const { page, until, audible } = await openWithSound(t);
  await until(() => document.querySelector(".service-display-note").textContent === "Press the page to hear its sound.", "the word about the sound");
  assert.equal(await note(page).isVisible(), true);
  assert.equal(await audible(), false, "no sound before the person pressed");
  await page.evaluate(() => window.engineCut());
  await until(() => window.engine.turns === 2 && window.picture.videoWidth > 0, "the picture after a cut");
  assert.equal(await audible(), false, "a cut is no press");

  await page.mouse.click(400, 300);
  await until(() => !window.sounds[0].muted, "the sound after the press");
  assert.equal(await page.getByText(waitsForAPress).isVisible(), false, "the word goes with the press");
  await page.evaluate(() => window.engineCut());
  await until(() => window.engine.turns === 3 && window.picture.videoWidth > 0 && window.engine.peers.audio.connectionState === "connected", "the picture after another cut");
  await until(() => !window.sounds[0].muted && !window.sounds[0].paused && !window.picture.muted, "the sound comes back without a press");
  assert.equal(await page.getByText(waitsForAPress).isVisible(), false);
});

test("where the web browser still wants a press, the picture goes on and the page says so again", async (t) => {
  const { page, until, audible } = await openWithSound(t, { refuses: true });
  await page.mouse.click(400, 300);
  await page.evaluate(() => window.engineCut());
  await until(() => window.engine.turns === 2 && window.picture.videoWidth > 0, "the picture after a cut");
  await page.getByText(waitsForAPress).waitFor();
  assert.equal(await audible(), false);
  await until(() => !window.picture.paused, "the picture goes on");
});

test("a web browser that cannot show the picture reads why, and Home does not try again and again", async (t) => {
  const { page } = await openWithSound(t, { only: "h264" });
  await page.getByText("This web browser cannot show websites from Browser. Open Home in another web browser, such as Firefox or Google Chrome.").waitFor();
  await page.waitForTimeout(300);
  assert.equal(await page.evaluate(() => window.engine.turns), 1);
  await page.evaluate(() => { window.only = ""; });
  await page.getByRole("button", { name: "Try again" }).click();
  await page.waitForFunction(() => window.picture.videoWidth > 0);
  assert.equal(await page.getByText("This web browser cannot show").isVisible(), false);
});

test("a phone reads where websites show while Home goes on trying, and a cut there stays a cut", async (t) => {
  const { page, until, audible } = await openWithSound(t, { only: "homes computer", phone: true });
  await until(() => window.tried(1), "the connection");
  await page.evaluate(() => window.engineCut());
  const why = page.getByText("The picture did not reach this device. Browser shows websites on the computer that runs Home.");
  await why.waitFor();
  // Under a name of its own Home cannot know whether this is its computer. So it goes on, and the words stay.
  for (const turn of [2, 3, 4]) {
    await page.waitForFunction((turn) => window.tried(turn), turn);
    await page.waitForTimeout(100);
    assert.equal(await why.isVisible(), true, "while it tries again");
    await page.evaluate(() => window.engineCut());
  }
  await page.getByRole("button", { name: "Try again" }).waitFor();
  const [words, screen, again] = [await why.boundingBox(), await page.locator(".service-display").boundingBox(), await page.getByRole("button", { name: "Try again" }).boundingBox()];
  assert.ok(words.x >= screen.x && words.x + words.width <= screen.x + screen.width && words.y + words.height <= screen.y + screen.height, "all of it is on the screen");
  assert.ok(again.y + again.height <= words.y, "and it does not lie on the button");
  // This device showed the picture. A try that fails while the line is away is no reason to give up.
  await page.evaluate(() => { window.only = ""; });
  await page.getByRole("button", { name: "Try again" }).tap();
  await until(() => window.picture.videoWidth > 0 && !window.picture.hidden, "the picture");
  await page.getByText(waitsForAPress).waitFor();
  assert.equal(await audible(), false, "Try again is no press on the page");
  await page.evaluate(() => { window.only = "homes computer"; window.engineCut(); });
  await until(() => window.tried(6), "the try while the line is away");
  await page.evaluate(() => window.engineCut());
  await until(() => window.tried(7), "and the next one");
  await page.waitForTimeout(100);
  assert.equal(await why.isVisible(), false, "this device showed the picture");
  await page.evaluate(() => { window.only = ""; window.engineCut(); });
  await until(() => window.engine.turns === 8 && window.picture.videoWidth > 0 && !window.picture.hidden, "the picture comes back by itself");
  assert.equal(await why.isVisible(), false);
});

test("a picture that reached this device and broke off before it showed is only interrupted", async (t) => {
  const { page, until } = await openWithSound(t, { only: "homes computer" });
  const reached = (turn) => page.evaluate(() => {
    const picture = window.viewers.at(-2);
    Object.defineProperty(picture, "iceConnectionState", { value: "connected", configurable: true });
    picture.dispatchEvent(new Event("iceconnectionstatechange"));
    window.said = [];
    window.engineCut();
  }).then(() => until(`window.tried(${turn})`, "the next try"));
  await until(() => window.tried(1), "the connection");
  await page.evaluate(() => {
    const words = document.querySelector(".service-display-note");
    new MutationObserver(() => window.said.push(words.textContent)).observe(words, { childList: true });
  });
  const only = async () => {
    const said = await page.evaluate(() => window.said);
    assert.ok(said.includes("The picture was interrupted. It comes back…"), said.join(" | "));
    assert.ok(!said.some((words) => words.includes("on the computer that runs Home")), said.join(" | "));
  };
  await reached(2);
  await only();
  // One that did not come here is told so, and the next one that does ends these words.
  await page.evaluate(() => window.engineCut());
  await page.getByText("Browser shows websites on the computer that runs Home.").waitFor();
  await until(() => window.tried(3), "the try after it");
  await reached(4);
  await only();
});

test("a sound that broke off before the picture came asks for no press on the page", async (t) => {
  const { page, until } = await open(t);
  await until(() => window.connects === 1, "the picture");
  await page.evaluate(() => {
    window.parts.onSoundLost();
    window.parts.setActiveBrowserPage();
    window.parts.onSoundWaits(true);
  });
  const again = page.getByRole("button", { name: "Try the sound again" });
  assert.equal(await note(page).textContent(), "There is no sound for this page.");
  assert.equal(await again.isVisible(), true);
  await again.click();
  await until(() => window.connects === 2, "the connection that the person asked for");
  await page.evaluate(() => window.parts.onSoundWaits(true));
  assert.equal(await note(page).textContent(), "Press the page to hear its sound.");
});
