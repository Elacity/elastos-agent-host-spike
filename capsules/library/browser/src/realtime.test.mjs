import assert from "node:assert/strict";
import test from "node:test";

import { createLibraryRealtime } from "./realtime.js";

// One upload of many files reports each file. While a listing runs, the page
// asks for no second one; what came meanwhile is listed once, afterwards.
test("a page lists its folder once at a time while files arrive", async (t) => {
  const folder = "localhost://Users/me/Pictures";
  let send;
  const body = new ReadableStream({ start(controller) { send = controller; } });
  const timers = new Map();
  let nextTimer = 0;
  globalThis.window = {
    setTimeout: (run) => { timers.set(++nextTimer, run); return nextTimer; },
    clearTimeout: (id) => timers.delete(id),
  };
  t.after(() => { delete globalThis.window; });
  // As in a browser, ending the request ends the reading of its answer.
  t.mock.method(globalThis, "fetch", async (_url, { signal }) => {
    signal.addEventListener("abort", () => send.error(signal.reason));
    return { ok: true, body };
  });
  const settled = () => new Promise((resolve) => setImmediate(resolve));
  const arrives = async (name) => {
    const events = [{ uri: `${folder}/${name}` }];
    const data = JSON.stringify({ schema: "elastos.library.events/v1", events });
    send.enqueue(new TextEncoder().encode(`event: library-events\ndata: ${data}\n\n`));
    await settled();
    for (const [id, run] of [...timers]) {
      timers.delete(id);
      void run();
    }
    await settled();
  };
  const running = [];
  let most = 0;
  const failures = [];
  const { startLibraryEventStream, stopLibraryEventStream } = createLibraryRealtime({
    // Only a listing can show these.
    applyFolderChanges: () => false,
    loadCurrentFolder: () => new Promise((resolve, reject) => {
      running.push({ resolve, reject });
      most = Math.max(most, running.length);
    }),
    parentUri: (uri) => uri.split("/").slice(0, -1).join("/"),
    showError: (error) => failures.push(error.message),
    state: { homeToken: "token", currentUri: folder },
  });
  const reading = startLibraryEventStream();
  await settled();

  await arrives("1.jpg");
  assert.equal(running.length, 1);
  for (const name of ["2.jpg", "3.jpg", "4.jpg"]) await arrives(name);
  assert.equal(most, 1, "a second listing started before the first one ended");

  running.pop().reject(new Error("Library is busy"));
  await settled();
  assert.deepEqual(failures, ["Library is busy"]);
  assert.equal(timers.size, 1, "the files that came meanwhile are listed, also after a failure");
  const [run] = timers.values();
  timers.clear();
  void run();
  assert.equal(running.length, 1);
  running.pop().resolve();
  await settled();
  assert.equal(timers.size, 0, "nothing new came, so nothing is listed again");
  stopLibraryEventStream();
  await reading;
});
