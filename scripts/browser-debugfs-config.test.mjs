import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { test } from "node:test";
import { resolveDebugfs } from "./browser-source-home-config.mjs";

function fixture(t) {
  const data = fs.mkdtempSync(path.join(os.tmpdir(), "browser-debugfs-"));
  t.after(() => fs.rmSync(data, { recursive: true, force: true }));
  return data;
}

test("fixed discovery refuses absent, relative and nonexecutable tools with a remedy", t => {
  const data = fixture(t);
  const bad = path.join(data, "debugfs");
  fs.writeFileSync(bad, "fixture", { mode: 0o600 });
  for (const explicit of [undefined, "debugfs", bad, data]) {
    assert.throws(() => resolveDebugfs(data, explicit, []), /brew install e2fsprogs.*source setup/);
  }
});

test("fixed OS locations are selected once in order", t => {
  const data = fixture(t);
  const tool = path.join(data, "os-debugfs");
  fs.writeFileSync(tool, "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  assert.equal(resolveDebugfs(data, undefined, [path.join(data, "absent"), tool]), tool);
  assert.throws(() => resolveDebugfs(data, path.join(data, "absent"), [tool]), /needs debugfs/);
});

test("source setup upgrades an old config and keeps the saved path on repeat setup", t => {
  const data = fixture(t);
  const bin = path.join(data, "bin");
  fs.mkdirSync(bin);
  fs.mkdirSync(path.join(data, "config"));
  const tool = path.join(bin, "debugfs");
  fs.writeFileSync(tool, "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  const file = path.join(data, "config/browser-engine-adapter.json");
  fs.writeFileSync(file, JSON.stringify({ adapters: [{ kind: "chromium_microvm", supervisor: {
    program: path.join(bin, "browser-vm-engine-supervisor"), env: {}
  } }] }));
  const setup = () => execFileSync(process.execPath, [path.join(import.meta.dirname, "browser-source-home-config.mjs"),
    "--data-dir", data, "--platform", "darwin-arm64"], { env: {}, stdio: "pipe" });
  setup();
  const read = () => JSON.parse(fs.readFileSync(file)).adapters[0].supervisor.env.ELASTOS_DEBUGFS_BIN;
  assert.equal(read(), tool);
  // A saved explicit path has priority over the first fresh-discovery candidate.
  const savedTool = path.join(data, "saved-debugfs");
  fs.writeFileSync(savedTool, "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  execFileSync(process.execPath, [path.join(import.meta.dirname, "browser-source-home-config.mjs"),
    "--data-dir", data, "--platform", "darwin-arm64"], {
      env: { ELASTOS_DEBUGFS_BIN: savedTool }, stdio: "pipe"
    });
  assert.equal(read(), savedTool);
  assert.ok(fs.existsSync(tool), "the first discovery candidate stays available");
  setup();
  assert.equal(read(), savedTool);
});

test("source setup refuses an unavailable explicit tool before replacing old config", t => {
  const data = fixture(t);
  fs.mkdirSync(path.join(data, "config"));
  const file = path.join(data, "config/browser-engine-adapter.json");
  const old = JSON.stringify({ adapters: [] });
  fs.writeFileSync(file, old);
  assert.throws(() => execFileSync(process.execPath, [path.join(import.meta.dirname, "browser-source-home-config.mjs"),
    "--data-dir", data, "--platform", "darwin-arm64"], {
      env: { ELASTOS_DEBUGFS_BIN: path.join(data, "absent-debugfs") }, stdio: "pipe"
    }), error => /brew install e2fsprogs.*source setup/.test(error.stderr.toString()));
  assert.equal(fs.readFileSync(file, "utf8"), old);
});
