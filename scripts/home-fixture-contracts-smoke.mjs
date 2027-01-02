import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { checkProductData } from "./check-product-data.mjs";
import vm from "node:vm";
import test from "node:test";
import { createRequire } from "node:module";
import { EventEmitter } from "node:events";
import { PassThrough, Writable } from "node:stream";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { spoken } from "./words.mjs";

const read = (path) => spoken(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
const require = createRequire(import.meta.url);

test("the product data of this tree is valid", () => {
  assert(checkProductData().capsules > 0);
});

test("source defaults require accepted VM media and matching human evidence", () => {
  const result = spawnSync(process.execPath, [fileURLToPath(new URL("./browser-objective-audit.mjs", import.meta.url))], { encoding: "utf8" });
  assert.equal(result.status, 1, result.stderr);
  const audit = JSON.parse(result.stdout);
  for (const id of ["single_vm_engine", "retired_native_engine_absent"]) {
    assert.equal(audit.criteria.find((entry) => entry.id === id).ok, true, id);
  }
  for (const id of ["vm_product_media_accepted", "manual_ux_accepted"]) {
    assert.equal(audit.criteria.find((entry) => entry.id === id).ok, false, id);
  }
  assert.equal(audit.product_provider_accepted, false);
});
const hostedDriver = read("scripts/browser-hosted-product-display-smoke.sh")
  .split("node - <<'NODE'\n")[1].split("\nNODE")[0];
async function hostedAdapterFixture(mode) {
  const child = new EventEmitter();
  child.stdout = new PassThrough();
  child.exitCode = null;
  child.signalCode = null;
  const operations = [], errors = [];
  let cleanup, generation, finish;
  const done = new Promise((resolve) => { finish = resolve; });
  child.stdin = new Writable({ write(chunk, _encoding, callback) {
    const request = JSON.parse(String(chunk));
    operations.push(request.op);
    let response = { status: "ok" };
    if (request.op === "launch") {
      generation = request.lifecycle_generation;
      cleanup = { page_id: "fixture-page", generation,
        stream_id: request.stream_session.stream_id, principal_id: request.principal_id };
      response.data = { schema: "elastos.browser.engine.page/v1", page_id: cleanup.page_id,
        runtime_cleanup: cleanup, direct_network: false, network_mode: "runtime_net_only",
        display_session: { schema: "elastos.browser.display-session/v1", mode: "webrtc_remote_display",
          backend_class: "product_compositor", display_backend: "fixture", audio: true, video: true,
          direct_network: false, network_mode: "runtime_net_only" } };
    }
    if (request.op === "close_page") {
      assert.deepEqual(request.runtime_cleanup, cleanup);
      assert.equal(request.principal_id, cleanup.principal_id);
      response = mode === "success" ? { status: "ok", data: {
        schema: "elastos.browser.engine-cleanup-result/v2", ...cleanup, binding: cleanup, terminal: true,
        effects: Object.fromEntries(["page_absent", "child_absent", "vm_absent", "route_absent", "socket_absent"]
          .map((effect) => [effect, true])),
      } } : { status: "error", code: "fixture_close_failed" };
    }
    if (request.op === "shutdown" && mode === "close_and_shutdown_failure") {
      response = { status: "error", code: "fixture_shutdown_failed" };
    }
    child.stdout.write(JSON.stringify(response) + "\n");
    callback();
    if (request.op === "shutdown") setImmediate(() => {
      child.exitCode = 0;
      child.stdout.end();
      child.emit("close", 0, null);
      setImmediate(finish);
    });
  } });
  child.kill = () => { throw new Error("unexpected forced fixture kill"); };
  const processFixture = { env: { CONFIG_PATH: "fixture", ADAPTER_BIN: "fixture" }, exitCode: 0 };
  vm.runInNewContext(hostedDriver, {
    require: (id) => id === "node:fs" ? { readFileSync: () => JSON.stringify({ adapters: [] }) }
      : id === "node:child_process" ? { spawn: () => child } : require(id),
    process: processFixture, console: { log() {}, error: (error) => errors.push(String(error)) },
    setTimeout, clearTimeout,
  });
  await done;
  assert.deepEqual(operations, ["init", "launch", "close_page", "shutdown"]);
  assert.equal(processFixture.exitCode, mode === "success" ? 0 : 1);
  if (mode !== "success") assert.match(errors.at(-1), /adapter close_page failed/);
  return { generation, errors };
}
for (const mode of ["success", "close_failure", "close_and_shutdown_failure"]) {
  test(`hosted adapter ${mode} retains ordered shutdown and first failure`, { timeout: 2000 }, async () => {
    const result = await hostedAdapterFixture(mode);
    if (mode === "close_and_shutdown_failure") {
      assert(result.errors.some((error) => error.includes("adapter shutdown failed")));
    }
  });
}
test("hosted adapter generations differ between runs", { timeout: 2000 }, async () => {
  const first = await hostedAdapterFixture("success");
  const second = await hostedAdapterFixture("success");
  assert.notEqual(first.generation, second.generation);
});
test("product data refuses missing input and missing declared install assets", () => {
  const fixture = mkdtempSync(join(tmpdir(), "home-data-refusal-"));
  try {
    assert.throws(() => checkProductData(fixture), /ENOENT/);
    const capsuleRoot = join(fixture, "capsules/assistant/sealed");
    mkdirSync(join(capsuleRoot, "browser"), { recursive: true });
    for(const name of ['home','system','wallet','wallet-walletconnect'])mkdirSync(join(fixture,'capsules',name,'browser'),{recursive:true});
    for (const folder of ["elastos/capsules", "elastos/crates"]) mkdirSync(join(fixture, folder), { recursive: true });
    mkdirSync(join(fixture, "docs"));
    mkdirSync(join(fixture, "scripts/walletconnect"), { recursive: true });
    writeFileSync(join(fixture, "scripts/rejected-terms.txt"), read("scripts/rejected-terms.txt"));
    writeFileSync(join(fixture, "scripts/walletconnect/adapter.mjs"), "");
    writeFileSync(join(fixture, "elastos/CHANGELOG.md"), "");
    const manifestPath = join(capsuleRoot, "capsule.json");
    writeFileSync(manifestPath, read("scripts/fixtures/former-pages/assistant/capsule.json"));
    assert.throws(() => checkProductData(fixture), /missing entrypoint/);
    writeFileSync(join(capsuleRoot, "browser/index.html"), "");
    assert.throws(() => checkProductData(fixture), /missing 32px icon/);
    writeFileSync(manifestPath, "{");
    assert.throws(() => checkProductData(fixture), SyntaxError);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});
