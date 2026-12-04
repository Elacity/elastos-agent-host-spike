#!/usr/bin/env node

import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function fail(message) {
  throw new Error(`Carrier dependency generation check failed: ${message}`);
}

function requireText(path, pattern, message) {
  const source = readFileSync(resolve(repoRoot, path), "utf8");
  if (!pattern.test(source)) {
    fail(message);
  }
  return source;
}

function loadMetadata(manifestPath) {
  const absoluteManifest = resolve(repoRoot, manifestPath);
  const result = spawnSync(
    "cargo",
    [
      "metadata",
      "--offline",
      "--locked",
      "--format-version",
      "1",
      "--manifest-path",
      absoluteManifest,
    ],
    {
      cwd: repoRoot,
      encoding: "utf8",
      env: process.env,
      maxBuffer: 64 * 1024 * 1024,
    },
  );
  if (result.status !== 0) {
    process.stderr.write(result.stderr || "");
    fail(`cargo metadata failed for ${manifestPath}`);
  }
  return JSON.parse(result.stdout);
}

function versions(metadata, name) {
  return [...new Set(
    metadata.packages
      .filter((pkg) => pkg.name === name)
      .map((pkg) => pkg.version),
  )].sort();
}

function requireVersions(metadata, graphName, name, expected, optional = []) {
  const actual = versions(metadata, name);
  const required = [...expected].sort();
  const allowed = [...new Set([...required, ...optional])].sort();
  const missing = required.filter((version) => !actual.includes(version));
  const unexpected = actual.filter((version) => !allowed.includes(version));
  if (missing.length > 0 || unexpected.length > 0) {
    fail(
      `${graphName} resolves ${name} as [${actual.join(", ")}], required [${required.join(", ")}], allowed [${allowed.join(", ")}]`,
    );
  }
}

function packageId(metadata, name, version) {
  const matches = metadata.packages.filter(
    (pkg) => pkg.name === name && pkg.version === version,
  );
  if (matches.length !== 1) {
    fail(`expected one ${name} ${version} package, found ${matches.length}`);
  }
  return matches[0].id;
}

function reaches(metadata, sourceId, targetId) {
  const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
  const pending = [sourceId];
  const visited = new Set();
  while (pending.length > 0) {
    const id = pending.pop();
    if (id === targetId) {
      return true;
    }
    if (visited.has(id)) {
      continue;
    }
    visited.add(id);
    const node = nodes.get(id);
    for (const dep of node?.deps || []) {
      pending.push(dep.pkg);
    }
  }
  return false;
}

function requireReachable(metadata, graphName, source, target) {
  const sourceId = packageId(metadata, source.name, source.version);
  const targetId = packageId(metadata, target.name, target.version);
  if (!reaches(metadata, sourceId, targetId)) {
    fail(
      `${graphName} does not connect ${source.name} ${source.version} to ${target.name} ${target.version}`,
    );
  }
}

function requireUnreachable(metadata, graphName, source, target) {
  if (!versions(metadata, target.name).includes(target.version)) {
    return;
  }
  const sourceId = packageId(metadata, source.name, source.version);
  const targetId = packageId(metadata, target.name, target.version);
  if (reaches(metadata, sourceId, targetId)) {
    fail(
      `${graphName} connects ${source.name} ${source.version} to ${target.name} ${target.version}`,
    );
  }
}

function inspectGraph(manifestPath, graphName) {
  const metadata = loadMetadata(manifestPath);
  // The default resolve must not carry the libp2p backend. The feature stays
  // off. Installed startup retains Iroh. requireUnreachable still holds: with
  // the 4.1.3 copy absent, identity cannot reach it.
  if (versions(metadata, "libp2p").length > 0) {
    fail(`${graphName} default resolve includes libp2p; libp2p-carrier stays off`);
  }
  if (versions(metadata, "curve25519-dalek").includes("4.1.3")) {
    fail(`${graphName} default resolve includes curve25519-dalek 4.1.3`);
  }
  const oldDalek = versions(metadata, "curve25519-dalek").filter((version) =>
    /^([0-4]\.|5\.0\.)/.test(version),
  );
  if (oldDalek.length > 0) {
    fail(`${graphName} default resolve includes curve25519-dalek ${oldDalek.join(", ")}`);
  }
  requireUnreachable(
    metadata,
    graphName,
    { name: "elastos-identity", version: "2.0.1" },
    { name: "curve25519-dalek", version: "4.1.3" },
  );
  const optional = new Map();
  const expected = new Map([
    ["iroh", ["1.0.3"]],
    ["iroh-gossip", ["0.101.0"]],
    ["iroh-mdns-address-lookup", ["0.4.0"]],
    ["distributed-topic-tracker", ["0.3.6"]],
    ["hickory-proto", ["0.26.2"]],
    ["hickory-resolver", ["0.26.2"]],
    ["ed25519-dalek", ["3.0.0"]],
    ["curve25519-dalek", ["5.1.0"]],
    ["crossbeam-epoch", ["0.9.20"]],
    ["quinn", ["0.11.9"]],
    ["quinn-proto", ["0.11.19"]],
    ["quick-xml", ["0.41.0"]],
    ["bincode", ["1.3.3"]],
  ]);
  for (const [name, expectedVersions] of expected) {
    requireVersions(metadata, graphName, name, expectedVersions, optional.get(name) || []);
  }
  for (const retiredName of ["iroh-quinn", "iroh-quinn-proto", "iroh-quinn-udp"]) {
    requireVersions(metadata, graphName, retiredName, []);
  }

  requireReachable(
    metadata,
    graphName,
    { name: "distributed-topic-tracker", version: "0.3.6" },
    { name: "iroh", version: "1.0.3" },
  );
  requireReachable(
    metadata,
    graphName,
    { name: "distributed-topic-tracker", version: "0.3.6" },
    { name: "iroh-gossip", version: "0.101.0" },
  );
  requireReachable(
    metadata,
    graphName,
    { name: "elastos-identity", version: "2.0.1" },
    { name: "ed25519-dalek", version: "3.0.0" },
  );
  requireReachable(
    metadata,
    graphName,
    { name: "iroh", version: "1.0.3" },
    { name: "ed25519-dalek", version: "3.0.0" },
  );
  requireReachable(
    metadata,
    graphName,
    { name: "distributed-topic-tracker", version: "0.3.6" },
    { name: "ed25519-dalek", version: "3.0.0" },
  );

  return {
    manifest: relative(repoRoot, resolve(repoRoot, manifestPath)),
    packages: Object.fromEntries(expected),
    unused_hickory: versions(metadata, "hickory-proto").includes("0.25.2"),
  };
}

requireText(
  "rust-toolchain.toml",
  /^channel = "1\.95\.0"$/m,
  "rust-toolchain.toml must pin Rust 1.95.0",
);
requireText(
  "elastos/Cargo.toml",
  /^rust-version = "1\.95"$/m,
  "the workspace MSRV must be Rust 1.95",
);
// ci.yml pins actions by commit; the comment names the toolchain branch it came from.
const ci = requireText(
  ".github/workflows/ci.yml",
  /dtolnay\/rust-toolchain@[0-9a-f]{40} # 1\.95\.0$/m,
  "CI must install Rust 1.95.0",
);
const ciToolchains = [...ci.matchAll(/dtolnay\/rust-toolchain@(?:[0-9a-f]{40} # )?([^\s]+)/g)].map(
  (match) => match[1],
);
if (
  ciToolchains.length === 0 ||
  ciToolchains.some((toolchain) => toolchain !== "1.95.0")
) {
  fail(`CI Rust toolchains must all be 1.95.0, got [${ciToolchains.join(", ")}]`);
}
requireText(
  "scripts/setup-source-home.sh",
  /minor < 95/,
  "source-home setup must reject Rust older than 1.95",
);
for (const path of ["README.md", "docs/GETTING_STARTED.md", "elastos/README.md"]) {
  requireText(path, /Rust 1\.95(\.0)?\+?|Rust 1\.95 or newer/, `${path} must document the Rust 1.95 floor`);
}
const serverManifest = requireText(
  "elastos/crates/elastos-server/Cargo.toml",
  /^ed25519-dalek = \{ version = "3\.0\.0", features = \["rand_core"\] \}$/m,
  "Runtime identity and the Carrier transport must share one Ed25519 3 generation",
);
if (/ed25519-dalek3|3\.0\.0-rc\.0/.test(serverManifest)) {
  fail("the server manifest must not bring back a second Ed25519 generation");
}
if (
  !/version = "=0\.57\.1"/.test(serverManifest) ||
  !/libp2p-noise 0\.47/.test(serverManifest) ||
  !/libp2p-identity 0\.3/.test(serverManifest) ||
  !/curve25519-dalek 5\.x/.test(serverManifest)
) {
  fail("the server manifest must state that libp2p 0.57.1 uses libp2p-noise 0.47 and libp2p-identity 0.3 on curve25519-dalek 5.x and stays off");
}
if (/curve25519-dalek 4\.1\.3/.test(serverManifest)) {
  fail("the server manifest must not say libp2p-carrier still pulls curve25519-dalek 4.1.3");
}
if (/^default = \[.*libp2p-carrier/m.test(serverManifest)) {
  fail("libp2p-carrier must stay out of default features");
}
requireText(
  "docs/design/p2-9-libp2p-backend.md",
  /`libp2p` is pinned at `=0\.57\.1`[\s\S]*`libp2p-noise` 0\.47 and `libp2p-identity` 0\.3[\s\S]*`curve25519-dalek` 5\.x/,
  "the libp2p design note must state that libp2p 0.57.1 uses libp2p-noise 0.47 and libp2p-identity 0.3 on curve25519-dalek 5.x",
);
for (const declaration of [
  /^iroh = "=1\.0\.3"$/m,
  /^iroh-gossip = "=0\.101\.0"$/m,
  /^iroh-mdns-address-lookup = "=0\.4\.0"$/m,
  /^distributed-topic-tracker = "=0\.3\.6"$/m,
  /^libp2p = \{ version = "=0\.57\.1", optional = true, default-features = false, features = \["tokio", "tcp", "noise", "yamux", "ed25519", "rendezvous", "ping", "macros"\] \}$/m,
  /^tokio-util = \{ version = "=0\.7\.19", optional = true, default-features = false, features = \["compat"\] \}$/m,
  /^libp2p-carrier = \["dep:libp2p", "dep:tokio-util"\]$/m,
]) {
  if (!declaration.test(serverManifest)) {
    fail(`server manifest is missing ${declaration}`);
  }
}
const carrierSource = requireText(
  "elastos/crates/elastos-server/src/carrier.rs",
  /ed25519_dalek::SigningKey::from_bytes\(&sk_bytes\)/,
  "tracker signing must cross the Ed25519 boundary as raw key bytes",
);
if (!/SecretKey::from_bytes\(&signing_key\.to_bytes\(\)\)/.test(carrierSource)) {
  fail("Iroh signing must cross the Ed25519 boundary as raw key bytes");
}

// quick-xml 0.41.0 is the patched release for RUSTSEC-2026-0194/0195.
const closedAdvisories = ["RUSTSEC-2026-0194", "RUSTSEC-2026-0195"];
// These match hickory 0.25.2 only. cargo-audit reads the lock file, so the
// exception stays while that version remains in either checked lock. Drop the
// exception when the record leaves. libp2p 0.57.1's dns and mdns crates use
// hickory 0.26, so 0.25.2 is not part of that tree.
const unusedHickoryAdvisories = [
  "RUSTSEC-2026-0118",
  "RUSTSEC-2026-0119",
  "RUSTSEC-2026-0487",
  "RUSTSEC-2026-0489",
  "RUSTSEC-2026-0490",
  "RUSTSEC-2026-0491",
  "RUSTSEC-2026-0504",
  "RUSTSEC-2026-0505",
  "RUSTSEC-2026-0511",
  "RUSTSEC-2026-0512",
  "RUSTSEC-2026-0514",
  "RUSTSEC-2026-0530",
  "RUSTSEC-2026-0531",
  "RUSTSEC-2026-0532",
  "RUSTSEC-2026-0549",
  "RUSTSEC-2026-0550",
  "RUSTSEC-2026-0551",
];
const auditConfigPath = resolve(repoRoot, "elastos/.cargo/audit.toml");
const auditConfig = existsSync(auditConfigPath) ? readFileSync(auditConfigPath, "utf8") : "";
for (const closed of closedAdvisories) {
  if (auditConfig.includes(closed)) {
    fail(`closed advisory ${closed} is still ignored`);
  }
}
function lockDeclares(lockRel, name, version) {
  const text = readFileSync(resolve(repoRoot, lockRel), "utf8");
  return new RegExp(`^name = "${name}"\\nversion = "${version}"`, "m").test(text);
}

function trackedLocks() {
  const result = spawnSync("git", ["ls-files", "*Cargo.lock"], {
    cwd: repoRoot,
    encoding: "utf8",
  });
  if (result.status !== 0) {
    fail("git ls-files failed while listing Cargo.lock files");
  }
  return result.stdout.split("\n").filter((line) => line.length > 0);
}

// Same rule as the cargo-audit job: no lock may record curve25519-dalek below 5.1.0.
for (const lock of trackedLocks()) {
  const text = readFileSync(resolve(repoRoot, lock), "utf8");
  if (/^name = "curve25519-dalek"\nversion = "([0-4]\.|5\.0\.)/m.test(text)) {
    fail(`${lock} records curve25519-dalek older than 5.1.0`);
  }
}
if (!lockDeclares("elastos/Cargo.lock", "libp2p", "0.57.1")) {
  fail("elastos/Cargo.lock must record libp2p 0.57.1");
}
if (!lockDeclares("elastos/Cargo.lock", "libp2p-noise", "0.47.0")) {
  fail("elastos/Cargo.lock must record libp2p-noise 0.47.0");
}
if (!lockDeclares("elastos/Cargo.lock", "libp2p-identity", "0.3.1")) {
  fail("elastos/Cargo.lock must record libp2p-identity 0.3.1");
}

const graphs = [
  inspectGraph("elastos/Cargo.toml", "Runtime workspace"),
  inspectGraph("capsules/object-provider/Cargo.toml", "object-provider workspace"),
];
const unusedHickory = [
  "elastos/Cargo.lock",
  "capsules/object-provider/Cargo.lock",
].some((lock) => lockDeclares(lock, "hickory-proto", "0.25.2"));
for (const advisory of unusedHickoryAdvisories) {
  const ignored = auditConfig.includes(advisory);
  if (unusedHickory && !ignored) {
    fail(`${advisory} needs a reviewed exception while hickory-proto 0.25.2 stays in a lock`);
  }
  if (!unusedHickory && ignored) {
    fail(`${advisory} is still ignored after hickory-proto 0.25.2 left the locks`);
  }
}

const report = {
  schema: "elastos.carrier-dependency-generation-check/v1",
  ok: true,
  rust: "1.95.0",
  graphs,
  advisory_disposition: {
    closed: closedAdvisories,
    accepted: unusedHickory ? unusedHickoryAdvisories : [],
    point_updates: {
      "RUSTSEC-2026-0204": "crossbeam-epoch 0.9.20",
      "RUSTSEC-2026-0185": "quinn-proto 0.11.15",
    },
  },
};

console.log(JSON.stringify(report, null, 2));
