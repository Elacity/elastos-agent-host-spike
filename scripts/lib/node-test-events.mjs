// A separate pipe keeps test stdout and the spec display out of the guard protocol.
import { appendFileSync, writeSync } from "node:fs";
import { tracingChannel } from "node:diagnostics_channel";
import { inspect } from "node:util";

// The synchronous start record survives a test blocking the event loop before
// Node's asynchronous reporter can flush its enqueue/dequeue events.
if (process.env.NODE_TEST_CONTEXT === "child-v8" && process.env.NODE_TEST_GUARD_STARTS) {
  // Plain assertion scripts also need a normal beforeExit summary. Importing
  // node:test here makes an early process.exit distinguishable from completion.
  const { after } = await import("node:test");
  after(() => {});
  tracingChannel("node.test").subscribe({ start({ name, file, type }) {
    if (type === "test" && name !== "<root>") {
      appendFileSync(process.env.NODE_TEST_GUARD_STARTS, `${JSON.stringify({ name: name.slice(0, 160), file, startedAt: Date.now() })}\n`);
    }
  } });
}
export default async function* events(source) {
  for await (const { type, data } of source) {
    if (["test:enqueue", "test:dequeue", "test:pass", "test:fail", "test:complete", "test:summary", "test:stdout", "test:stderr"].includes(type)) {
      // JSON drops an error's message, so a failed test carries its text beside its data.
      const error = type === "test:fail" ? data.details?.error : undefined;
      const failure = error && { type: error.failureType, text: String(error.cause?.stack ?? inspect(error.cause ?? error)).slice(0, 20_000) };
      writeSync(3, `${JSON.stringify({ type, data, failure })}\n`);
    }
  }
}
