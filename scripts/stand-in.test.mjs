import assert from "node:assert/strict";
import { once } from "node:events";
import net from "node:net";
import test from "node:test";
import { createServer } from "./lib/stand-in.mjs";

// What the server's own listener gives back for one request, with its answer started and its body half sent or whole.
async function ends(t, answer, { whole = false } = {}) {
  const server = createServer(answer);
  const [listener] = server.listeners("request");
  server.removeAllListeners("request");
  const ended = new Promise((resolve) => server.on("request", (...pair) =>
    resolve(listener(...pair).then(() => "went on", (error) => error.code || error.message))));
  t.after(() => { server.closeAllConnections(); server.close(); });
  await once(server.listen(0, "127.0.0.1"), "listening");
  const page = net.connect(server.address().port, "127.0.0.1").on("error", () => {});
  page.write(`POST /api HTTP/1.1\r\nhost: home\r\ncontent-length: ${whole ? 4 : 400}\r\n\r\nhalf`);
  if (!whole) setTimeout(() => page.destroy(), 50);
  return ended.finally(() => page.destroy());
}
const read = async (request) => { for await (const part of request) assert.ok(part); };

test("a page that goes away in the middle of its request does not end the test", async (t) => {
  assert.equal(await ends(t, read), "went on");
});

test("every other error of a stand-in still ends the test", async (t) => {
  assert.equal(await ends(t, async (request) => { await read(request); throw new Error("the test is wrong"); }, { whole: true }), "the test is wrong");
  assert.equal(await ends(t, async () => { throw new Error("before the body was read"); }), "before the body was read");
  const lost = Object.assign(new Error("another connection was lost"), { code: "ECONNRESET" });
  assert.equal(await ends(t, async (request) => { await read(request); throw lost; }, { whole: true }), "ECONNRESET");
});
