#!/usr/bin/env node

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const read = (path) => readFileSync(resolve(root, path), "utf8");
const json = (path) => JSON.parse(read(path));
const exists = (path) => existsSync(resolve(root, path));
const internalCopy = /\b(runtime mirror|projection|schema|derived facts?|capability surface|provider boundary|hostcall|launch token)\b/i;

const paths = {
  component: "templates/capsules/component-app/capsule.json",
  web: "templates/capsules/web-app/capsule.json",
  viewer: "templates/capsules/viewer-content/viewer.capsule.json",
  content: "templates/capsules/viewer-content/content.capsule.json",
  provider: "templates/capsules/provider-contract/capsule.json",
};
const manifests = Object.fromEntries(
  Object.entries(paths).map(([name, path]) => [name, json(path)]),
);

for (const [name, manifest] of Object.entries(manifests)) {
  for (const field of ["schema", "name", "version", "description", "author", "role", "type", "entrypoint"]) {
    assert.equal(typeof manifest[field], "string", `${name} template requires ${field}`);
    assert.ok(manifest[field].trim(), `${name} template requires non-empty ${field}`);
  }
  assert.equal(manifest.schema, "elastos.capsule/v1", `${name} template schema drifted`);
  const publicCopy = [
    manifest.description,
    ...(manifest.interfaces || []).flatMap((entry) => [
      entry.description,
      ...(entry.methods || []).map((method) => method.description),
    ]),
  ].filter(Boolean);
  for (const copy of publicCopy) {
    assert.ok(!internalCopy.test(copy), `${name} template uses internal public copy: ${copy}`);
  }
}

// The component names each interface package it uses, and its source finds them.
const packages = { "elastos:core@0.1": "core-0.1", "elastos:ui@0.2": "ui-0.2" };
const digest = (folder) => createHash("sha256").update(read(`elastos/wit/packages/${folder}/package.wit`)).digest("hex");
assert.equal(manifests.component.runtime_abi, "elastos.component/v1");
assert.deepEqual(manifests.component.wit_interfaces,
  Object.fromEntries(Object.entries(packages).map(([id, folder]) => [id, digest(folder)])));
assert.equal(manifests.component.execution, "component");
for (const field of ["bus_contract", "wit_world_sha256", "permissions", "authority", "capabilities", "interfaces"]) {
  assert.ok(!(field in manifests.component), `the component template has no ${field}`);
}
// A copy belongs in capsules/<name>, so that is where its interface paths start.
const witPaths = [...read("templates/capsules/component-app/src/lib.rs").matchAll(/^\s*"([^"]+\/wit\/packages\/[^"]+)",$/gm)]
  .map((match) => resolve(root, "capsules/example-component-app", match[1]));
assert.deepEqual(witPaths, Object.values(packages).map((folder) => resolve(root, "elastos/wit/packages", folder)),
  "a copied component template must find its interface packages");

assert.equal(manifests.web.execution, "web-projection");
assert.equal(manifests.web.runtime_abi, "elastos.runtime-projection/v1");
assert.match(manifests.web.interfaces[0].methods[0].resource, /^localhost:\/\//);
assert.ok(exists("templates/capsules/web-app/browser/index.html"));
assert.ok(exists("templates/capsules/web-app/browser/app.js"));

assert.equal(manifests.viewer.role, "viewer");
assert.equal(manifests.content.role, "content");
assert.equal(manifests.content.type, "data");
assert.equal(manifests.content.viewer, manifests.viewer.name);
// Home refuses content that has a field for a program.
assert.deepEqual(Object.keys(manifests.content).sort(), [
  "author", "description", "entrypoint", "name", "role", "schema", "type", "version", "viewer",
]);
const accepts = manifests.viewer.interfaces
  .flatMap((entry) => entry.methods || [])
  .flatMap((method) => method.input_schema?.accepts || []);
assert.ok(accepts.some((entry) => entry.viewer === manifests.content.viewer));
assert.ok(accepts.some((entry) => entry.extensions?.includes(".example")));
assert.ok(exists("templates/capsules/viewer-content/browser/index.html"));
assert.ok(exists("templates/capsules/viewer-content/sample.example"));

assert.equal(manifests.provider.role, "provider");
assert.match(manifests.provider.provides, /^localhost:\/\//);
assert.equal(manifests.provider.authority.capabilities[0].resource, manifests.provider.provides);
assert.equal(manifests.provider.interfaces[0].methods[0].resource, manifests.provider.provides);
assert.ok(manifests.provider.authority?.reason);
assert.ok(manifests.provider.authority?.capabilities?.length > 0);
assert.ok(manifests.provider.authority?.audit_events?.length > 0);
assert.ok(exists("templates/capsules/provider-contract/README.md"));

console.log("PASS capsule templates");
