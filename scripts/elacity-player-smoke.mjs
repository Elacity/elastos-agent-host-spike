import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

const playerModule = await import(
  new URL("../capsules/elacity-player/browser/player.js", import.meta.url)
);

const {
  MAX_VIEWER_MEDIA_PART_BYTES,
  MAX_VIEWER_SEGMENT_COUNT,
  PRESENTATION_CONTROLS_ONLY,
  PRESENTATION_IMAGE_TRACK,
  PRESENTATION_POSTER,
  createPlayerController,
  parseViewerOpenData,
  parseViewerPartData,
  presentationFor,
  renditionHasImageTrack,
} = playerModule;

function createDeferred() {
  let resolve;
  let reject;
  const promise = new Promise((nextResolve, nextReject) => {
    resolve = nextResolve;
    reject = nextReject;
  });
  return { promise, resolve, reject };
}

async function flushMicrotasks(rounds = 8) {
  for (let index = 0; index < rounds; index += 1) {
    await Promise.resolve();
  }
}

// 2.1 gives each request a time limit of its own, which takes a few more turns.
async function waitForMicrotaskCondition(check, rounds = 64) {
  for (let index = 0; index < rounds; index += 1) {
    if (check()) {
      return;
    }
    await Promise.resolve();
  }
  assert.ok(check(), "expected condition to become true");
}

function jsonResponse(payload, options = {}) {
  return {
    ok: options.ok ?? true,
    async text() {
      return JSON.stringify(payload);
    },
  };
}

function base64(bytes) {
  return Buffer.from(bytes).toString("base64");
}

class FakeSourceBuffer extends EventTarget {
  constructor(recordedBuffers, failOnAppend = false) {
    super();
    this.recordedBuffers = recordedBuffers;
    this.failOnAppend = failOnAppend;
  }

  appendBuffer(bytes) {
    if (this.failOnAppend) {
      queueMicrotask(() => this.dispatchEvent(new Event("error")));
      return;
    }
    this.recordedBuffers.push(Array.from(bytes));
    queueMicrotask(() => this.dispatchEvent(new Event("updateend")));
  }
}

class FakeMediaSource extends EventTarget {
  static supported = new Set();

  static isTypeSupported(mimeType) {
    return this.supported.has(mimeType);
  }

  constructor(recordedBuffers, failOnAppend = false) {
    super();
    this.recordedBuffers = recordedBuffers;
    this.failOnAppend = failOnAppend;
    this.sourceBuffer = null;
    this.ended = false;
  }

  addSourceBuffer(mimeType) {
    this.mimeType = mimeType;
    this.sourceBuffer = new FakeSourceBuffer(this.recordedBuffers, this.failOnAppend);
    return this.sourceBuffer;
  }

  endOfStream() {
    this.ended = true;
  }
}

class FakeVideo extends EventTarget {
  constructor() {
    super();
    this.src = "";
    this.playCalls = 0;
    this.pauseCalls = 0;
    this.loadCalls = 0;
    this.poster = "";
    this.classes = new Set();
    this.classList = {
      toggle: (name, force) => {
        if (force) {
          this.classes.add(name);
        } else {
          this.classes.delete(name);
        }
      },
    };
  }

  async play() {
    this.playCalls += 1;
  }

  pause() {
    this.pauseCalls += 1;
  }

  load() {
    this.loadCalls += 1;
  }

  getAttribute(name) {
    return name === "poster" ? this.poster || null : null;
  }

  removeAttribute(name) {
    if (name === "src") {
      this.src = "";
    }
  }
}

function createDom() {
  const video = new FakeVideo();
  const status = { textContent: "", dataset: {} };
  const overlay = {
    hidden: false,
    children: [],
    appendChild(child) {
      this.children.push(child);
    },
    removeChild(child) {
      this.children = this.children.filter((entry) => entry !== child);
    },
  };
  const overlayText = { textContent: "" };
  const library = new EventTarget();
  library.hidden = true;
  const play = new EventTarget();
  play.focus = () => {};
  const nodes = new Map([
    ["player-video", video],
    ["player-status", status],
    ["player-overlay", overlay],
    ["player-overlay-text", overlayText],
    ["player-open-library", library],
    ["player-play", play],
  ]);
  return {
    video,
    status,
    overlay,
    overlayText,
    library,
    play,
    documentObject: {
      getElementById(id) {
        return nodes.get(id);
      },
      createElement(tag) {
        assert.equal(tag, "button");
        return new EventTarget();
      },
    },
  };
}

function createWindowObject() {
  const listeners = new Map();
  return {
    addEventListener(type, listener) {
      listeners.set(type, listener);
    },
    dispatch(type) {
      listeners.get(type)?.(new Event(type));
    },
  };
}

function createUrlObject(factory) {
  return {
    createObjectURL(mediaSource) {
      queueMicrotask(() => mediaSource.dispatchEvent(new Event("sourceopen")));
      return factory(mediaSource);
    },
    revokeObjectURL() {},
  };
}

function createMediaSourceClass(recordedBuffers, failOnAppend = false) {
  return class extends FakeMediaSource {
    static supported = FakeMediaSource.supported;

    constructor() {
      super(recordedBuffers, failOnAppend);
    }
  };
}

function createFetchHarness(responses) {
  const requests = [];
  return {
    requests,
    fetchImpl: async (url, options = {}) => {
      const op = String(url).split("/").pop();
      const body = JSON.parse(options.body);
      requests.push({ url, op, body, keepalive: options.keepalive === true, names: options.headers["x-elastos-home-token"] });
      const next = responses.shift();
      if (!next) {
        throw new Error(`unexpected request for ${op}`);
      }
      return typeof next === "function" ? next({ op, body, options }) : next;
    },
  };
}

test("presentation prefers an image track, then a poster, then the controls alone", () => {
  assert.equal(renditionHasImageTrack("avc1.640028,mp4a.40.2"), true);
  assert.equal(renditionHasImageTrack("AV01.0.04M.08"), true);
  assert.equal(renditionHasImageTrack("vp09.00.10.08"), true);
  assert.equal(renditionHasImageTrack("mp4a.40.2"), false);
  assert.equal(renditionHasImageTrack("opus"), false);
  assert.equal(renditionHasImageTrack(""), false);

  // An image track wins even when a poster is also set.
  assert.equal(
    presentationFor({ codecs: "avc1.640028" }, "cover.png"),
    PRESENTATION_IMAGE_TRACK,
  );
  assert.equal(presentationFor({ codecs: "avc1.640028" }, ""), PRESENTATION_IMAGE_TRACK);
  assert.equal(presentationFor({ codecs: "mp4a.40.2" }, "cover.png"), PRESENTATION_POSTER);
  // Nothing is substituted when there is neither.
  assert.equal(presentationFor({ codecs: "mp4a.40.2" }, ""), PRESENTATION_CONTROLS_ONLY);
  assert.equal(presentationFor({ codecs: "mp4a.40.2" }, "   "), PRESENTATION_CONTROLS_ONLY);
  assert.equal(presentationFor({}, null), PRESENTATION_CONTROLS_ONLY);
});

test("player plays an audio rendition and collapses the frame to its controls", async () => {
  const mintId = "1a".repeat(32);
  const handle = "2b".repeat(32);
  const openData = {
    schema: "elastos.library.runtime-custody-viewer/v1",
    mint_id: mintId,
    viewer_session_handle: handle,
    expires_at: 123,
    mime_type: "audio/mp4",
    codecs: "mp4a.40.2",
    content_kind: "media",
    has_init_segment: true,
    segment_count: 1,
  };
  const part = (bytes) => ({
    schema: "elastos.library.runtime-custody-viewer-part/v1",
    mint_id: mintId,
    viewer_session_handle: handle,
    encoding: "base64",
    data: base64(bytes),
  });
  const fetchHarness = createFetchHarness([
    jsonResponse({ status: "ok", data: openData }),
    jsonResponse({ status: "ok", data: part([9, 8, 7]) }),
    jsonResponse({ status: "ok", data: part([6, 5]) }),
  ]);
  const recordedBuffers = [];
  const dom = createDom();
  const windowObject = createWindowObject();
  const MediaSourceClass = createMediaSourceClass(recordedBuffers);
  MediaSourceClass.supported.add('audio/mp4; codecs="mp4a.40.2"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject,
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-audio",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:player-audio"),
  });

  await controller.startPlayback();

  assert.equal(dom.overlay.hidden, true);
  assert.equal(dom.status.textContent, "Playing");
  assert.equal(dom.video.playCalls, 1);
  assert.deepEqual(recordedBuffers, [[9, 8, 7], [6, 5]]);
  assert.deepEqual([...dom.video.classes], ["audio-only"]);
  assert.deepEqual(
    fetchHarness.requests.map(({ op }) => op),
    ["open_viewer", "read_viewer", "read_viewer"],
  );
});

test("player keeps the frame for an audio rendition that has a poster", async () => {
  const mintId = "3c".repeat(32);
  const handle = "4d".repeat(32);
  const openData = {
    schema: "elastos.library.runtime-custody-viewer/v1",
    mint_id: mintId,
    viewer_session_handle: handle,
    expires_at: 123,
    mime_type: "audio/mp4",
    codecs: "mp4a.40.2",
    content_kind: "media",
    has_init_segment: true,
    segment_count: 1,
  };
  const part = (bytes) => ({
    schema: "elastos.library.runtime-custody-viewer-part/v1",
    mint_id: mintId,
    viewer_session_handle: handle,
    encoding: "base64",
    data: base64(bytes),
  });
  const fetchHarness = createFetchHarness([
    jsonResponse({ status: "ok", data: openData }),
    jsonResponse({ status: "ok", data: part([1, 2]) }),
    jsonResponse({ status: "ok", data: part([3]) }),
  ]);
  const recordedBuffers = [];
  const dom = createDom();
  dom.video.poster = "cover.png";
  const MediaSourceClass = createMediaSourceClass(recordedBuffers);
  MediaSourceClass.supported.add('audio/mp4; codecs="mp4a.40.2"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject: createWindowObject(),
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-poster",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:player-poster"),
  });

  await controller.startPlayback();

  assert.equal(dom.status.textContent, "Playing");
  assert.deepEqual([...dom.video.classes], []);
});

test("player opens, reads ordered media parts, and closes once on ended", async () => {
  const mintId = "ab".repeat(32);
  const handle = "cd".repeat(32);
  const openData = {
    schema: "elastos.library.runtime-custody-viewer/v1",
    mint_id: mintId,
    viewer_session_handle: handle,
    expires_at: 123,
    mime_type: "video/mp4",
    codecs: "avc1.640028",
    content_kind: "media",
    has_init_segment: true,
    segment_count: 2,
  };
  const part = (bytes) => ({
    schema: "elastos.library.runtime-custody-viewer-part/v1",
    mint_id: mintId,
    viewer_session_handle: handle,
    encoding: "base64",
    data: base64(bytes),
  });
  const finalSegment = createDeferred();
  const fetchHarness = createFetchHarness([
    jsonResponse({ status: "ok", data: openData }),
    jsonResponse({ status: "ok", data: part([1, 2, 3]) }),
    jsonResponse({ status: "ok", data: part([4, 5]) }),
    () => finalSegment.promise,
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        close_result: "closed",
      },
    }),
  ]);
  const recordedBuffers = [];
  const dom = createDom();
  const windowObject = createWindowObject();
  const MediaSourceClass = createMediaSourceClass(recordedBuffers);
  MediaSourceClass.supported.add('video/mp4; codecs="avc1.640028"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject,
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-1",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:player"),
  });

  const playbackPromise = controller.startPlayback();
  await waitForMicrotaskCondition(
    () =>
      fetchHarness.requests.length === 4
      && dom.overlay.hidden === true
      && dom.status.textContent === "Playing"
      && dom.video.playCalls === 1,
  );

  assert.equal(dom.overlay.hidden, true);
  assert.equal(dom.status.textContent, "Playing");
  assert.equal(dom.video.playCalls, 1);
  assert.deepEqual(recordedBuffers, [[1, 2, 3], [4, 5]]);
  assert.deepEqual([...dom.video.classes], []);

  finalSegment.resolve(jsonResponse({ status: "ok", data: part([6, 7]) }));
  await playbackPromise;
  dom.video.dispatchEvent(new Event("ended"));
  await flushMicrotasks();

  assert.deepEqual(recordedBuffers, [[1, 2, 3], [4, 5], [6, 7]]);
  assert.equal(dom.overlay.hidden, true);
  assert.equal(dom.status.textContent, "Playing");
  assert.equal(dom.video.playCalls, 1);
  assert.deepEqual(
    fetchHarness.requests.map(({ op, body }) => ({ op, body })),
    [
      { op: "open_viewer", body: { mint_id: mintId } },
      {
        op: "read_viewer",
        body: { mint_id: mintId, viewer_session_handle: handle },
      },
      {
        op: "read_viewer",
        body: { mint_id: mintId, viewer_session_handle: handle, segment_index: 0 },
      },
      {
        op: "read_viewer",
        body: { mint_id: mintId, viewer_session_handle: handle, segment_index: 1 },
      },
      {
        op: "close_viewer",
        body: { mint_id: mintId, viewer_session_handle: handle },
      },
    ],
  );
});

test("a tab accepts exactly one purchase from its start", () => {
  const mint = "a".repeat(64);
  for (const tabStart of [{}, { mint_id: mint.toUpperCase() }, { mint_id: [mint] },
    { mint_id: mint + " " }, { mint_id: mint, other: mint }]) {
    assert.throws(() => createPlayerController({
      documentObject: createDom().documentObject, windowObject: createWindowObject(),
      locationObject: { search: "?mint_id=" + mint }, tabStart,
    }), /unavailable/i);
  }
});

test("a tab retries and seeks on its own purchase while the other tab keeps playing", async () => {
  function purchase(mint_id, retry) {
    const dom = createDom();
    const mediaSourceClass = createMediaSourceClass([]);
    mediaSourceClass.supported.add('audio/mp4; codecs="mp4a.40.2"');
    const handles = ["1".repeat(64), "2".repeat(64)];
    const session = viewer_session_handle => ({ mint_id, viewer_session_handle });
    const ok = data => jsonResponse({ status: "ok", data });
    const open = handle => ok({
      ...session(handle), schema: "elastos.library.runtime-custody-viewer/v2",
      content_kind: "media", expires_at: 123,
      renditions: [{ rendition: "audio", mime_type: "audio/mp4", codecs: "mp4a.40.2", segment_count: 1 }],
    });
    const part = handle => ok({
      ...session(handle), schema: "elastos.library.runtime-custody-viewer-part/v1",
      encoding: "base64", data: base64([8]),
    });
    const [first, next] = handles;
    const { requests, fetchImpl } = createFetchHarness([
      ...(retry ? [jsonResponse({ status: "error" }, { ok: false })] : []),
      open(first), part(first), part(first), ok({ closed: true }),
      open(next), part(next), ok({ closed: true }),
    ]);
    const controller = createPlayerController({
      documentObject: dom.documentObject, windowObject: createWindowObject(), locationObject: { hash: `#opening=tab-${mint_id[0]}` },
      tabStart: { mint_id }, fetchImpl, mediaSourceClass, urlObject: createUrlObject(() => "blob:film"),
    });
    return { ...dom, requests, controller };
  }
  const a = "a".repeat(64);
  const b = "b".repeat(64);
  const first = purchase(a, false);
  const second = purchase(b, true);
  await Promise.all([first.controller.startPlayback(), second.controller.startPlayback()]);
  first.video.currentTime = 4;
  assert.equal(second.library.hidden, false);
  const [retry] = second.overlay.children;
  assert.equal(retry.textContent, "Try again");
  second.video.play = async function () {
    if (++this.playCalls === 1) throw new Error("tap required");
  };
  retry.dispatchEvent(new Event("click"));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(second.library.hidden, true);
  assert.equal(second.play.hidden, false);
  second.play.dispatchEvent(new Event("click"));
  await flushMicrotasks();
  assert.equal(second.overlay.hidden, true);
  // The fake buffer holds no ranges. This seek needs a fresh session.
  second.video.currentTime = 10;
  second.video.dispatchEvent(new Event("seeking"));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(second.video.playCalls, 3);
  second.controller.dispose();
  await second.controller.closeViewer();
  assert.equal(second.video.src, "");
  assert.deepEqual(second.requests.map(({ op }) => op), [
    "open_viewer", "open_viewer", "read_viewer", "read_viewer", "close_viewer",
    "open_viewer", "read_viewer", "close_viewer",
  ]);
  assert.deepEqual(second.requests.filter(r => r.op === "close_viewer").map(r => r.body.viewer_session_handle),
    ["1".repeat(64), "2".repeat(64)]);
  assert.ok(second.requests.every(r => r.body.mint_id === b && r.names === "tab-b"), "each request names its own tab");
  assert.deepEqual(first.requests.map(({ op }) => op), ["open_viewer", "read_viewer", "read_viewer"]);
  assert.ok(first.requests.every(r => r.body.mint_id === a && r.names === "tab-a"));
  assert.deepEqual([first.video.playCalls, first.video.pauseCalls, first.video.currentTime], [1, 0, 4]);
  // A native close can race the handoff from an evicted range.
  first.video.dispatchEvent(new Event("seeking"));
  first.controller.dispose();
  await first.controller.closeViewer();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(first.requests.slice(3).map(r => r.op), ["close_viewer"]);
});

test("Back during a pending tab open hands back the late stream for that purchase", async () => {
  const mint = "a".repeat(64);
  const handle = "b".repeat(64);
  const tabStart = { mint_id: mint };
  const pending = createDeferred();
  const { requests, fetchImpl } = createFetchHarness([
    () => pending.promise,
    jsonResponse({ status: "ok", data: { closed: true } }),
  ]);
  const dom = createDom();
  const controller = createPlayerController({
    documentObject: dom.documentObject, windowObject: createWindowObject(),
    locationObject: { hash: "#opening=first" }, tabStart, fetchImpl,
    mediaSourceClass: createMediaSourceClass([]),
  });
  tabStart.mint_id = "c".repeat(64);
  const playback = controller.startPlayback();
  assert.deepEqual(requests.map(({ body }) => body), [{ mint_id: mint }]);
  controller.dispose();
  pending.resolve(jsonResponse({ status: "ok", data: {
    schema: "elastos.library.runtime-custody-viewer/v1", mint_id: mint,
    viewer_session_handle: handle, expires_at: 123, mime_type: "video/mp4",
    codecs: "avc1.640028", content_kind: "media", has_init_segment: true, segment_count: 1,
  } }));
  await playback;
  assert.deepEqual(requests.map(({ op, body, keepalive }) => [op, body, keepalive]), [
    ["open_viewer", { mint_id: mint }, false],
    ["close_viewer", { mint_id: mint, viewer_session_handle: handle }, true],
  ]);
  assert.equal(dom.video.playCalls, 0);
});

test("player sends one keepalive close on pagehide", async () => {
  const mintId = "ef".repeat(32);
  const handle = "01".repeat(32);
  const fetchHarness = createFetchHarness([
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        expires_at: 123,
        mime_type: "video/mp4",
        codecs: "avc1.640028",
        content_kind: "media",
        has_init_segment: true,
        segment_count: 1,
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: base64([9]),
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: base64([8]),
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        close_result: "closed",
      },
    }),
  ]);
  const dom = createDom();
  const windowObject = createWindowObject();
  const MediaSourceClass = createMediaSourceClass([]);
  MediaSourceClass.supported.add('video/mp4; codecs="avc1.640028"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject,
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-2",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:player"),
  });

  await controller.startPlayback();
  windowObject.dispatch("pagehide");
  dom.video.dispatchEvent(new Event("ended"));
  await controller.closeViewer();

  assert.equal(
    fetchHarness.requests.filter((request) => request.op === "close_viewer").length,
    1,
  );
  assert.equal(
    fetchHarness.requests.find((request) => request.op === "close_viewer")?.keepalive,
    true,
  );
});

test("player keeps the first visible state when quiet close fails", async () => {
  const mintId = "90".repeat(32);
  const handle = "ab".repeat(32);
  const fetchHarness = createFetchHarness([
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        expires_at: 123,
        mime_type: "video/mp4",
        codecs: "avc1.640028",
        content_kind: "media",
        has_init_segment: true,
        segment_count: 1,
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: base64([1]),
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: base64([2]),
      },
    }),
    jsonResponse({ status: "error", message: "private close detail" }),
  ]);
  const dom = createDom();
  const windowObject = createWindowObject();
  const MediaSourceClass = createMediaSourceClass([]);
  MediaSourceClass.supported.add('video/mp4; codecs="avc1.640028"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject,
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-quiet",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:quiet"),
  });

  const unhandled = [];
  const onUnhandled = (error) => unhandled.push(error);
  process.on("unhandledRejection", onUnhandled);
  try {
    await controller.startPlayback();
    windowObject.dispatch("pagehide");
    dom.video.dispatchEvent(new Event("ended"));
    await flushMicrotasks();
  } finally {
    process.off("unhandledRejection", onUnhandled);
  }

  assert.equal(dom.status.textContent, "Playing");
  assert.equal(unhandled.length, 0);
  assert.equal(
    fetchHarness.requests.filter((request) => request.op === "close_viewer").length,
    1,
  );
});

test("player appends no malformed part and closes the stalled session on pagehide", async () => {
  const mintId = "12".repeat(32);
  const handle = "34".repeat(32);
  const fetchHarness = createFetchHarness([
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        expires_at: 123,
        mime_type: "video/mp4",
        codecs: "avc1.640028",
        content_kind: "media",
        has_init_segment: true,
        segment_count: 1,
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: "*",
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        close_result: "closed",
      },
    }),
  ]);
  const dom = createDom();
  const windowObject = createWindowObject();
  const recordedBuffers = [];
  const MediaSourceClass = createMediaSourceClass(recordedBuffers);
  MediaSourceClass.supported.add('video/mp4; codecs="avc1.640028"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject,
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-3",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:player"),
  });

  const playback = controller.startPlayback();
  await flushMicrotasks(24);

  assert.equal(dom.overlay.hidden, false);
  assert.equal(dom.status.dataset.state, "error");
  assert.match(dom.status.textContent, /Media data is unavailable|Protected media is unavailable/);
  assert.deepEqual(dom.overlay.children.map((child) => child.textContent), ["Try again"]);
  assert.equal(recordedBuffers.length, 0);
  assert.equal(fetchHarness.requests.filter((request) => request.op === "close_viewer").length, 0);
  windowObject.dispatch("pagehide");
  await playback;
  assert.equal(
    fetchHarness.requests.filter((request) => request.op === "close_viewer").length,
    1,
  );
});

test("player parser rejects malformed viewer data", async () => {
  const protectContractsSource = await readFile(
    new URL(
      "../elastos/crates/elastos-protected-content-provider-contracts/src/protect.rs",
      import.meta.url,
    ),
    "utf8",
  );
  const decryptContractsSource = await readFile(
    new URL(
      "../elastos/crates/elastos-protected-content-provider-contracts/src/decrypt.rs",
      import.meta.url,
    ),
    "utf8",
  );
  const maxSegmentsMatch = protectContractsSource.match(
    /pub const MAX_PROTECT_MEDIA_SEGMENTS_V1: u32 = (\d+);/,
  );
  const maxPartBytesMatch = decryptContractsSource.match(
    /pub const MAX_VIEWER_MEDIA_PART_BYTES_V1: usize = (\d+)\s*\*\s*1024\s*\*\s*1024;/,
  );
  assert.equal(
    Number(maxSegmentsMatch?.[1] || 0),
    MAX_VIEWER_SEGMENT_COUNT,
    "player segment bound must track the protected-content contract",
  );
  assert.equal(
    Number(maxPartBytesMatch?.[1] || 0) * 1024 * 1024,
    MAX_VIEWER_MEDIA_PART_BYTES,
    "player part-size bound must track the protected-content contract",
  );
  assert.throws(
    () =>
      parseViewerOpenData(
        {
          schema: "elastos.library.runtime-custody-viewer/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          expires_at: 1,
          mime_type: "video/mp4",
          codecs: "avc1.640028",
          content_kind: "media",
          has_init_segment: true,
        },
        "ab".repeat(32),
      ),
    /Viewer response is unavailable/,
  );
  assert.throws(
    () =>
      parseViewerOpenData(
        {
          schema: "elastos.library.runtime-custody-viewer/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          expires_at: 1,
          mime_type: "video/mp4",
          codecs: "avc1.640028",
          content_kind: "media",
          has_init_segment: true,
          segment_count: MAX_VIEWER_SEGMENT_COUNT + 1,
        },
        "ab".repeat(32),
      ),
    /Viewer response is unavailable/,
  );
  // A non-media session must be refused outright: the player has no renderer
  // for object chunk geometry, and its segment ladder would misread it.
  assert.throws(
    () =>
      parseViewerOpenData(
        {
          schema: "elastos.library.runtime-custody-viewer/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          expires_at: 1,
          mime_type: "video/mp4",
          codecs: "avc1.640028",
          content_kind: "object",
          has_init_segment: true,
          segment_count: 1,
        },
        "ab".repeat(32),
      ),
    /Viewer response is unavailable/,
  );
  assert.throws(
    () =>
      parseViewerPartData(
        {
          schema: "elastos.library.runtime-custody-viewer-part/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          encoding: "utf8",
          data: "abc",
        },
        "ab".repeat(32),
        "cd".repeat(32),
      ),
    /Media data is unavailable/,
  );
  assert.throws(
    () =>
      parseViewerPartData(
        {
          schema: "elastos.library.runtime-custody-viewer-part/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          encoding: "base64",
          data: "AA",
        },
        "ab".repeat(32),
        "cd".repeat(32),
      ),
    /Media data is unavailable/,
  );
  assert.throws(
    () =>
      parseViewerPartData(
        {
          schema: "elastos.library.runtime-custody-viewer-part/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          encoding: "base64",
          data: "AA=A",
        },
        "ab".repeat(32),
        "cd".repeat(32),
      ),
    /Media data is unavailable/,
  );
  const oversizedPartData = Buffer.alloc(MAX_VIEWER_MEDIA_PART_BYTES + 1, 7).toString("base64");
  assert.throws(
    () =>
      parseViewerPartData(
        {
          schema: "elastos.library.runtime-custody-viewer-part/v1",
          mint_id: "ab".repeat(32),
          viewer_session_handle: "cd".repeat(32),
          encoding: "base64",
          data: oversizedPartData,
        },
        "ab".repeat(32),
        "cd".repeat(32),
      ),
    /Media data is unavailable/,
  );
});

test("player source keeps only typed provider routes", async () => {
  const source = await readFile(
    new URL("../capsules/elacity-player/browser/player.js", import.meta.url),
    "utf8",
  );
  assert(!source.includes("/api/viewers/"), "player must keep the typed provider route");
  assert(!source.includes("principal_id"), "player must not send caller authority fields");
  assert(!source.includes("proof_binding_id"), "player must not send caller authority fields");
  assert(!source.includes("grant_id"), "player must not send caller authority fields");
});

test("player preserves the first failure and closes once under repeated media errors", async () => {
  const mintId = "56".repeat(32);
  const handle = "78".repeat(32);
  const fetchHarness = createFetchHarness([
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        expires_at: 123,
        mime_type: "video/mp4",
        codecs: "avc1.640028",
        content_kind: "media",
        has_init_segment: true,
        segment_count: 1,
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: base64([1]),
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer-part/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        encoding: "base64",
        data: base64([2]),
      },
    }),
    jsonResponse({
      status: "ok",
      data: {
        schema: "elastos.library.runtime-custody-viewer/v1",
        mint_id: mintId,
        viewer_session_handle: handle,
        close_result: "closed",
      },
    }),
  ]);
  const dom = createDom();
  const windowObject = createWindowObject();
  const MediaSourceClass = createMediaSourceClass([], true);
  MediaSourceClass.supported.add('video/mp4; codecs="avc1.640028"');
  const controller = createPlayerController({
    documentObject: dom.documentObject,
    windowObject,
    locationObject: {
      search: `?mint_id=${mintId}`,
      hash: "#home_token=token-4",
    },
    fetchImpl: fetchHarness.fetchImpl,
    mediaSourceClass: MediaSourceClass,
    urlObject: createUrlObject(() => "blob:player"),
  });

  await controller.startPlayback();
  dom.video.dispatchEvent(new Event("error"));
  dom.video.dispatchEvent(new Event("error"));
  await Promise.resolve();

  assert.equal(dom.status.textContent, "Media data is unavailable.");
  assert.deepEqual(dom.overlay.children.map((child) => child.textContent), ["Try again"]);
  assert.equal(
    fetchHarness.requests.filter((request) => request.op === "close_viewer").length,
    1,
  );
});
