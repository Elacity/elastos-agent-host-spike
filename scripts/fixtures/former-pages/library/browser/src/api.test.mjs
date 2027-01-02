import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryRuntime } from "./api.js";

function libraryRuntimeWithFrame() {
  const posts = [];
  const listeners = new Map();
  const top = {
    postMessage(payload, origin) {
      posts.push({ payload, origin });
    },
  };
  globalThis.window = {
    location: {
      search: "?home_origin=https%3A%2F%2Fhome.test",
      origin: "https://home.test",
    },
    top,
    addEventListener(type, callback) {
      if (!listeners.has(type)) {
        listeners.set(type, []);
      }
      listeners.get(type).push(callback);
    },
    removeEventListener(type, callback) {
      const values = listeners.get(type) || [];
      listeners.set(type, values.filter((entry) => entry !== callback));
    },
    dispatchEvent(event) {
      for (const callback of listeners.get(event.type) || []) {
        callback(event);
      }
      return true;
    },
    clearTimeout() {},
    setTimeout(_fn, _ms) {
      return 0;
    },
  };
  const runtime = createLibraryRuntime({ getHomeToken: () => "home-token" });
  return { runtime, posts, window: globalThis.window };
}

test("Library openTarget refuses a Creator handoff that exceeds Home bounds", () => {
  const { runtime, posts } = libraryRuntimeWithFrame();
  const opened = runtime.openTarget("creator", {
    library_uri: "localhost://Users/test/Videos/movie.mp4",
    library_name: "n".repeat(257),
  });
  assert.equal(opened, false);
  assert.deepEqual(posts, []);
});

test("Library openTarget sends a bounded Creator handoff to Home", async () => {
  const { runtime, posts, window: frame } = libraryRuntimeWithFrame();
  const query = {
    library_uri: "localhost://Users/test/Videos/movie.mp4",
    library_revision: "rev:movie",
    library_name: "movie.mp4",
  };
  const opening = runtime.openTarget("creator", query);
  assert.equal(typeof opening?.then, "function");
  assert.equal(posts.length, 1);
  assert.equal(posts[0].payload.type, "home:open-target");
  assert.equal(posts[0].payload.target, "creator");
  assert.deepEqual(posts[0].payload.query, query);
  assert.equal(posts[0].payload.homeToken, "home-token");
  assert.match(posts[0].payload.requestId, /^[0-9a-f-]{36}$/i);
  frame.dispatchEvent({
    type: "message",
    source: frame.top,
    origin: "https://home.test",
    data: {
      type: "home:open-target-result",
      requestId: posts[0].payload.requestId,
      target: "creator",
      ok: true,
    },
  });
  assert.equal(await opening, true);
});

test("An upload that Home refuses for want of room says so, and any other failure stays open", async () => {
  const answers = [
    [507, { status: "error", code: "not_enough_space", message: "not enough free space" }, "not_enough_space"],
    // The disk filled while Home saved the file.
    [200, { status: "error", code: "not_enough_space", message: "the disk is full" }, "not_enough_space"],
    [500, { status: "error", code: "upload_session_error", message: "failed" }, undefined],
  ];
  const before = globalThis.XMLHttpRequest;
  try {
    for (const [status, answer, code] of answers) {
      const { runtime } = libraryRuntimeWithFrame();
      globalThis.XMLHttpRequest = class {
        upload = {};
        open() {}
        setRequestHeader() {}
        send() {
          Object.assign(this, { status, responseText: JSON.stringify(answer) });
          this.onload();
        }
      };
      const file = { size: 4, type: "text/plain" };
      const failed = await runtime.uploadObject({ uri: "localhost://Users/test/a.txt", file }).then(() => null, (error) => error);
      assert.equal(failed.code, code);
      assert.equal(failed.refused, false);
    }
  } finally {
    globalThis.XMLHttpRequest = before;
  }
});

test("When the disk is full, Home is asked only for what is missing, and forgets the rest only when told", async () => {
  const chunk = 512 * 1024;
  const size = chunk + 10;
  const before = [globalThis.XMLHttpRequest, globalThis.fetch];
  const full = [507, { status: "error", code: "not_enough_space", message: "no room" }];
  const ok = [200, { status: "ok", data: { upload_id: "one" } }];
  // Which request meets the full disk first: a part, or the last step.
  for (const [refusals, expected] of [
    [["chunk 524288", "finish"], ["start", "chunk 0", "chunk 524288", "?", "chunk 524288", "finish", "?", "finish"]],
    [["finish"], ["start", "chunk 0", "chunk 524288", "finish", "?", "finish"]],
  ]) {
    const asked = [];
    const answer = (request) => {
      asked.push(request);
      if (request !== refusals[0]) return ok;
      refusals.shift();
      return full;
    };
    try {
      globalThis.XMLHttpRequest = class {
        upload = {};
        open() {}
        setRequestHeader(name, value) { if (name === "x-elastos-upload-offset") this.offset = value; }
        send() {
          const [status, body] = answer(`chunk ${this.offset}`);
          Object.assign(this, { status, responseText: JSON.stringify(body) });
          this.onload();
        }
      };
      globalThis.fetch = async (path, { method }) => {
        const [status, body] = answer(method === "DELETE" ? "forget" : path.split("/").at(-1));
        return { ok: status === 200, status, text: async () => JSON.stringify(body) };
      };
      const { runtime } = libraryRuntimeWithFrame();
      const file = { size, type: "video/mp4", slice: (from, to) => ({ size: to - from }) };
      let send = () => runtime.uploadObject({ uri: "localhost://Users/test/film.mp4", file });
      let last;
      for (let saved = false; !saved;) {
        await send().then(() => { saved = true; }, (error) => {
          last = error;
          asked.push("?");
          assert.equal(error.code, "not_enough_space");
          send = error.again;
        });
      }
      assert.deepEqual(asked, expected);
      await last.giveUp();
      assert.equal(asked.at(-1), "forget");
    } finally {
      [globalThis.XMLHttpRequest, globalThis.fetch] = before;
    }
  }
});

test("Library openTarget resolves false when Home rejects the open", async () => {
  const { runtime, posts, window: frame } = libraryRuntimeWithFrame();
  const query = {
    library_uri: "localhost://Users/test/Videos/movie.mp4",
    library_revision: "rev:movie",
    library_name: "movie.mp4",
  };
  const opening = runtime.openTarget("creator", query);
  const requestId = posts[0].payload.requestId;
  frame.dispatchEvent({
    type: "message",
    source: frame.top,
    origin: "https://home.test",
    data: {
      type: "home:open-target-result",
      requestId,
      target: "creator",
      ok: false,
      reason: "Home denied this open target.",
    },
  });
  assert.equal(await opening, false);
});
test("An upload is confirmed only by an answer that Library can read", async () => {
  const { runtime } = libraryRuntimeWithFrame();
  const before = [globalThis.XMLHttpRequest, globalThis.fetch];
  let answer = "";
  globalThis.XMLHttpRequest = class {
    upload = {};
    open() {}
    setRequestHeader() {}
    send() {
      [this.status, this.responseText] = answer;
      this.onload();
    }
  };
  globalThis.fetch = async (path) => path.endsWith("/start") ? Response.json({ status: "ok", data: { upload_id: "one" } })
    : new Response(answer[1], { status: answer[0] });
  const upload = (size) => runtime.uploadObject({ uri: "localhost://Users/a/a.txt", file: new Blob(["x".repeat(size)]), mime: "text/plain" });
  try {
    for (const size of [1, 600 * 1024]) {
      for (const none of ["<html>", "", "null", "{}", "[]", '"ok"']) {
        answer = [200, none];
        const refused = await upload(size).then(() => null, (error) => error);
        assert.equal(refused?.message, "Library could not read what Home answered.", none);
        assert.equal(refused.refused, false, "nobody knows, so Library does not go on with the next file");
        await assert.rejects(runtime.providerApi("trash", {}), /could not read what Home answered/, none);
      }
      answer = [413, "<html>"];
      assert.equal((await upload(size).catch((error) => error)).refused, true);
      answer = [200, JSON.stringify({ status: "ok", data: { object: { revision: "rev:1" } } })];
      assert.equal((await upload(size)).object.revision, "rev:1");
    }
  } finally {
    [globalThis.XMLHttpRequest, globalThis.fetch] = before;
  }
});
