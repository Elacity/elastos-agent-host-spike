// Stand in for the line-oriented view. A turn stays in flight until the test answers it.
import assert from "node:assert/strict";
import childProcess from "node:child_process";
import { EventEmitter } from "node:events";
import { unlinkSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { relative } from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";

import { fakeCargo } from "./lib/home-desk-build-fixture.mjs";
import { createDeskView } from "./lib/home-desk-view.mjs";

function children(t) {
  const started = [];
  const mock = t.mock.method(childProcess, "spawn", (program) => {
    const child = Object.assign(new EventEmitter(), {
      program,
      stdin: new PassThrough(), stdout: new PassThrough(),
      kill() { this.killed = true; },
    });
    started.push(child);
    return child;
  });
  syncBuiltinESMExports();
  t.after(() => { mock.mock.restore(); syncBuiltinESMExports(); });
  return started;
}

test("a leftover desktop view cannot stand in for the example Cargo names", (t) => {
  const { current, build, report } = fakeCargo(t);
  const started = children(t);
  const desk = createDeskView();
  assert.equal(build.mock.callCount(), 1);
  desk.start();
  assert.equal(started[0].program, current);
  desk.end();
  const manifest = report.manifest_path;
  report.manifest_path = "/other/Cargo.toml";
  assert.throws(createDeskView, /desktop view/);
  report.manifest_path = manifest;
  report.target.name = "other";
  assert.throws(createDeskView, /desktop view/);
  build.mock.mockImplementation(() => ({ status: 1 }));
  assert.throws(createDeskView, /cargo build/);
  assert.equal(started.length, 1);
});

test("an explicit desktop view must match the build, including at restart", (t) => {
  const { old } = fakeCargo(t);
  const started = children(t);
  process.env.HOME_DESK_VIEW = relative(process.cwd(), old);
  assert.throws(createDeskView, /HOME_DESK_VIEW/);
  writeFileSync(old, "current");
  const desk = createDeskView();
  desk.start();
  assert.equal(started[0].program, old);
  desk.stop();
  writeFileSync(old, "old");
  assert.throws(() => desk.start(), /desktop view/);
  assert.equal(started.length, 1);
});

// Everything that was written so far. One read may give one piece of it.
const written = (stream) => {
  let text = "";
  for (let piece; (piece = stream.read()) !== null;) text += piece;
  return text;
};

const url = new URL("http://localhost/desk?page=tab&after=0");
const turn = JSON.stringify({ home_desk: { page: "tab", turn: 1, told: [] } });

test("stopping the view answers every pending turn and keeps old replies out of the next view", { timeout: 1000 }, async (t) => {
  fakeCargo(t);
  const started = children(t);
  const desk = createDeskView();
  const post = () => desk.answer("POST", url, () => turn);
  desk.start();
  const pending = [post(), post()];
  await Promise.resolve();
  assert.equal(written(started[0].stdin), `${turn}\n${turn}\n`);
  const reading = post();
  const waiting = desk.answer("GET", url);
  desk.stop();
  assert.ok(started[0].killed);
  desk.start();
  assert.equal((await waiting).status, 404);
  for (const answer of [...pending, reading]) assert.equal((await answer).status, 409);
  assert.equal(started[1].stdin.read(), null);
  started[0].stdout.write('{"turn":99}\n');
  assert.equal(desk.last, null);
  const next = post();
  await Promise.resolve();
  started[1].stdout.write('{"turn":1}\n');
  assert.equal((await next).status, 204);
  const scene = await desk.answer("GET", url);
  assert.equal(scene.status, 200);
  assert.equal(scene.headers["x-elastos-desk-revision"], "1");
  assert.deepEqual(JSON.parse(scene.body), { turn: 1 });
  desk.end();
});

test("only creating a desk may build its view, with a deadline and no retry on failure", async (t) => {
  const { build, old } = fakeCargo(t);
  unlinkSync(old);
  build.mock.mockImplementation(() => ({ status: 1 }));
  const module = await import("./lib/home-desk-view.mjs?build");
  assert.equal(build.mock.callCount(), 0);
  assert.throws(() => module.createDeskView(), /cargo build/);
  assert.equal(build.mock.callCount(), 1);
  const [program, args, options] = build.mock.calls[0].arguments;
  assert.equal(program, "cargo");
  assert.equal(args[0], "build");
  assert.ok(args.includes("--locked"));
  assert.ok(args.includes("--message-format=json-render-diagnostics"));
  assert.match(args[args.indexOf("--manifest-path") + 1], /capsules\/home-desk\/Cargo.toml$/);
  assert.deepEqual(args.slice(-2), ["--example", "lines"]);
  assert.equal(options.timeout, 120_000);
});

test("an unexpected end of the view fails the turn instead of leaving it pending", { timeout: 1000 }, async (t) => {
  fakeCargo(t);
  const started = children(t);
  const desk = createDeskView();
  desk.start();
  const post = () => desk.answer("POST", url, () => turn);
  const pending = post();
  await Promise.resolve();
  started[0].stdout.end();
  await assert.rejects(pending, /view ended/);
  await assert.rejects(post(), /view ended/);
  desk.end();
});
