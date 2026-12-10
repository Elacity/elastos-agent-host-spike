import assert from "node:assert/strict";
import { createServer } from "node:http";
import { once } from "node:events";
import test from "node:test";
import { closeSmokeServer, whenReady } from "./browser-smoke-ready.mjs";

test("whenReady resolves when the signal makes the state true", async () => {
  let open = true;
  const events = new EventTarget();
  const pending = whenReady(
    () => !open,
    (notify) => {
      const onSignal = () => notify();
      events.addEventListener("settled", onSignal);
      return () => events.removeEventListener("settled", onSignal);
    },
  );
  open = false;
  events.dispatchEvent(new Event("settled"));
  await pending;
});

test("whenReady sees a state that is already true", async () => {
  let subscribed = false;
  await whenReady(() => true, () => {
    subscribed = true;
    return () => {};
  });
  assert.equal(subscribed, false);
});

test("closeSmokeServer finishes while a keep-alive client is still open", async () => {
  const server = createServer((_request, response) => {
    response.end("ok");
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  const response = await fetch(`http://127.0.0.1:${port}/`);
  assert.equal(await response.text(), "ok");
  await closeSmokeServer(server);
  assert.equal(server.listening, false);
});
