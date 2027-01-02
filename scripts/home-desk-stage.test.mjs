// Exercise the stage's request handler directly, including a page that left mid-turn.
import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";
import { fakeCargo } from "./lib/home-desk-build-fixture.mjs";
import { serve } from "./lib/home-desk-stage.mjs";

test("an interrupted POST leaves no trace and the next POST still works", async (t) => {
  fakeCargo(t);
  let handle;
  t.mock.method(http, "createServer", (listener) => {
    handle = listener;
    return {
      once() { return this; },
      listen(port, host, ready) { ready(); },
      address: () => ({ port: 0 }),
    };
  });
  const server = await serve();
  const turns = [];
  server.view.answer = async (method, url, read) => {
    turns.push(JSON.parse(await read()));
    return { status: 204 };
  };
  const post = (path, aborted) => handle({
    method: "POST", url: `/api/apps/home/${path}`, aborted,
    async *[Symbol.asyncIterator]() {
      yield '{"text":"plan",';
      if (aborted) throw Object.assign(new Error("aborted"), { code: "ECONNRESET" });
      yield '"app":"library"}';
    },
  }, { writeHead(status) { return { end: () => status }; } });

  for (const path of ["search", "desk", "state", "frame/shown"]) {
    await post(path, true);
  }
  assert.deepEqual([server.searches, turns, server.saves, server.shown], [[], [], [], []]);
  assert.equal(await post("search", false), 200);
  assert.equal(await post("desk", false), 204);
  assert.equal(await post("state", false), 200);
  assert.equal(await post("frame/shown", false), 204);
  const message = { text: "plan", app: "library" };
  assert.deepEqual([server.searches, turns, server.saves, server.shown], [["plan"], [message], [message], ["library"]]);
  // A complete but invalid request still fails the smoke.
  await assert.rejects(handle({
    method: "POST", url: "/api/apps/home/search", complete: true,
    async *[Symbol.asyncIterator]() { yield "null"; },
  }, {}), TypeError);

  // The view must own the request before the page finishes sending the turn.
  let restarted = false;
  server.view.answer = async (method, url, read) => {
    const started = restarted;
    await read();
    return { status: started === restarted ? 204 : 409 };
  };
  const turn = post("desk", false);
  restarted = true;
  assert.equal(await turn, 409);
});
