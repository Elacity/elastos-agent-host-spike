import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const root = new URL("../", import.meta.url);
for (const [script, selector] of [["setup-source-home", "app_source_dir"], ["publish-release", "resolve_capsule_dir"]]) {
  test(`${script} always selects the Inbox component`, () => {
    const source = readFileSync(new URL(`scripts/${script}.sh`, root), "utf8");
    const part = source.match(new RegExp(`^${selector}\\(\\) \\{[\\s\\S]*?^\\}`, "m"))[0];
    const folder = (options) => execFileSync("bash", ["-c", `${part}\n${selector} inbox`], {
      cwd: root, encoding: "utf8", env: { PATH: process.env.PATH, ROOT: ".", ...options },
    }).trim().replace(/^\.\//, "");
    assert.equal(folder({}), "capsules/inbox/sealed");
    assert.equal(folder({ ELASTOS_SEALED_INBOX: "1" }), "capsules/inbox/sealed");
    assert.equal(folder({ ELASTOS_SEALED_INBOX: "0" }), "capsules/inbox/sealed");
    const manifest = JSON.parse(readFileSync(new URL(folder({}) + "/capsule.json", root), "utf8"));
    assert.equal(manifest.execution, "component");
  });
}

test("Inbox has only its component", () => {
  assert.equal(existsSync(new URL("capsules/inbox/browser", root)), false);
  assert.equal(existsSync(new URL("capsules/inbox/capsule.json", root)), false);
});

for (const [name, folder] of [["inbox", "sealed"], ["chat-room", "app"]]) {
  for (const installed of [false, true]) {
    test(`${installed ? "source Home" : "release"} requires ${name} component metadata without --app-source`, (t) => {
      const dir = mkdtempSync(join(tmpdir(), "component-integrity-"));
      t.after(() => rmSync(dir, { recursive: true, force: true }));
      const source = join(dir, "capsules", name, folder);
      const data = join(dir, "installed");
      const manifest = join(dir, "components.json");
      mkdirSync(source, { recursive: true });
      copyFileSync(new URL(`capsules/${name}/${folder}/capsule.json`, root), join(source, "capsule.json"));
      writeFileSync(join(source, `${name}.component.wasm`), "fixture component");
      if (installed) cpSync(source, join(data, "capsules", name), { recursive: true });
      const verify = (capsules) => {
        writeFileSync(manifest, JSON.stringify({ capsules, profiles: { "source-home": { components: [name] } } }));
        return spawnSync("python3", ["scripts/components-release-integrity-check.py",
          "--manifest", manifest, "--source-root", dir,
          ...installed ? ["--profile", "source-home", "--source-home-data-dir", data] : [],
        ], { cwd: root, encoding: "utf8" });
      };
      const missing = verify({});
      assert.equal(missing.status, 1, missing.stdout);
      assert.ok(missing.stderr.includes(`${name}: installed components manifest missing capsule metadata`));
      const downgraded = verify({ [name]: { execution: "web-projection", entrypoint_sha256: "sha256:" + "0".repeat(64) } });
      assert.equal(downgraded.status, 1, downgraded.stdout);
      assert.ok(downgraded.stderr.includes(`${name}: capsule metadata execution mismatch`));
      assert.ok(downgraded.stderr.includes(`${name}: entrypoint_sha256 mismatch`));
    });
  }
}

for (const mode of [undefined, "", "1", "0"]) {
  test(`source Home stamps and verifies Inbox with ELASTOS_SEALED_INBOX=${mode ?? "<unset>"}`, (t) => {
    const dir = mkdtempSync(join(tmpdir(), "inbox-package-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const source = join(dir, "capsules/inbox");
    const data = join(dir, "installed");
    const installed = join(data, "capsules/inbox");
    mkdirSync(join(source, "sealed"), { recursive: true });
    copyFileSync(new URL("capsules/inbox/sealed/capsule.json", root), join(source, "sealed/capsule.json"));
    writeFileSync(join(source, "sealed/inbox.component.wasm"), "fixture component");
    cpSync(join(source, "sealed"), installed, { recursive: true });
    const manifest = join(data, "components.json");
    writeFileSync(manifest, JSON.stringify({ profiles: { "source-home": { components: ["inbox"] } } }));
    const env = { PATH: process.env.PATH, TMPDIR: tmpdir() };
    if (mode !== undefined) env.ELASTOS_SEALED_INBOX = mode;
    const run = (script, args) => spawnSync("python3", [`scripts/${script}.py`, ...args], {
      cwd: root, env, encoding: "utf8",
    });
    const platform = mode === undefined ? "darwin-arm64" : "linux-amd64";
    const stamp = () => run("stamp-source-home-capsule-metadata", [
      "--components", manifest, "--data-dir", data, "--root", dir, "--platform", platform,
      "--managed-state", join(data, "managed.json"), "--capsule", "inbox",
    ]);
    const verify = () => run("components-release-integrity-check", [
      "--manifest", manifest, "--platform", platform, "--profile", "source-home",
      "--source-root", dir, "--source-home-data-dir", data,
    ]);
    const stamped = stamp();
    assert.equal(stamped.status, 0, stamped.stderr);
    const entry = JSON.parse(readFileSync(manifest, "utf8")).capsules.inbox;
    assert.equal(entry.entrypoint, "inbox.component.wasm");
    const original = JSON.parse(readFileSync(join(source, "sealed/capsule.json"), "utf8"));
    assert.deepEqual(entry.wit_interfaces, original.wit_interfaces);
    const checked = verify();
    assert.equal(checked.status, 0, checked.stderr);
    const sourceFile = join(source, "sealed/capsule.json");
    const next = { ...original, wit_interfaces: { ...original.wit_interfaces } };
    next.wit_interfaces["elastos:ui@0.2"] = JSON.parse(
      readFileSync(new URL("examples/hello/capsule.json", root), "utf8"),
    ).wit_interfaces["elastos:ui@0.2"];
    delete next.wit_interfaces["elastos:ui@0.3"];
    writeFileSync(sourceFile, JSON.stringify(next));
    const drift = verify();
    assert.equal(drift.status, 1);
    assert.match(drift.stderr, /capsule metadata wit_interfaces mismatch/);
    assert.match(drift.stderr, /installed manifest wit_interfaces mismatch/);
    writeFileSync(sourceFile, JSON.stringify(original));
    writeFileSync(join(installed, entry.entrypoint), "changed after install");
    const restamp = stamp();
    assert.equal(restamp.status, 1);
    assert.match(restamp.stderr, /built\/installed entrypoint mismatch/);
    const recheck = verify();
    assert.equal(recheck.status, 1);
    assert.match(recheck.stderr, /source\/installed entrypoint mismatch/);
  });
}
