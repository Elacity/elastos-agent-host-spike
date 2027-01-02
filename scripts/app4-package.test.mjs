import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const root = new URL("../", import.meta.url);
const read = path => readFileSync(new URL(path, root), "utf8");

test("Home resolves Browser service links from the installed launch target", () => {
  const gateway = name => read(`elastos/crates/elastos-server/src/api/gateway_${name}.rs`);
  for (const file of ["home_runtime", "home_system", "browser"]) {
    assert.doesNotMatch(gateway(file), /"\/apps\/browser\/"/);
  }
  assert.match(gateway("home_system"), /home_launch_target\(data_dir, BROWSER_CAPSULE_ID\)/);
  assert.match(gateway("browser"), /home_launch_target\(&state.data_dir, BROWSER_CAPSULE_ID\)/);
});

test("the workspace and installed journeys build without the retired shell", () => {
  const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1", "--locked", "--offline"],
    { cwd: new URL("elastos/", root), encoding: "utf8" }));
  assert.deepEqual(metadata.packages.flatMap(pkg => pkg.targets).filter(t => t.name === "shell" && t.kind.includes("bin")), []);
  assert.ok(!JSON.parse(read("scripts/production-callers.json")).shipped.includes("elastos/capsules/shell"));
  for (const script of ["examples/move-home/try.sh", "examples/same-computer/show.sh",
    "scripts/a15r-installed-journey.sh", "scripts/component-worker-install-smoke.py"]) {
    assert.doesNotMatch(read(script), /-p shell\b|release\/shell\b/, script);
  }
});

for (const [game, place] of [
  ["gba-nonogram", "the artifacts folder"],
  ["gba-nonogram", "a local catalogue"],
  ["puzzle", "a local catalogue"],
]) {
  test(`${game} pins the local folder and resolves the signed emulator from the release: ${place}`, t => {
    const dir = mkdtempSync(join(tmpdir(), "game-package-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const helper = join(dir, "bundle-cid");
    const cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
    writeFileSync(helper, `#!/bin/sh
test "$(cat "$1/game.wasm")" = built && echo ${cid}
`);
    chmodSync(helper, 0o755);
    const manifest = execFileSync("bash", ["-euc", `
      source scripts/publish-release.sh
      mkdir -p "$TMPDIR/emulator/gba-emulator"
      echo built > "$TMPDIR/emulator/gba-emulator/game.wasm"
      echo '{"name":"gba-emulator","entrypoint":"game.wasm"}' > "$TMPDIR/emulator/gba-emulator/capsule.json"
      if [[ "$2" == "the artifacts folder" ]]; then
        ARTIFACTS_DIR="$TMPDIR"
        package="$ARTIFACTS_DIR/gba-emulator.capsule.tar.gz"
      else
        mkdir -p "$TMPDIR/support-assets-fixture"
        package="$TMPDIR/support-assets-fixture/gba-emulator.tar.gz"
      fi
      create_capsule_tar "$package" "$TMPDIR/emulator" gba-emulator
      if [[ "$2" == "a local catalogue" ]]; then
        # Exercise the same packaging contract in a catalogue that knows only this folder.
        jq '.external[$game] = {install_path:("capsules/" + $game)}' --arg game "$1" components.json > "$TMPDIR/components.json"
        mkdir "$TMPDIR/capsules"
        if [[ "$1" == puzzle ]]; then
          mkdir "$TMPDIR/capsules/$1"
          jq --arg game "$1" '.name = $game | .entrypoint = "puzzle.gba"' capsules/gba-nonogram/capsule.json > "$TMPDIR/capsules/$1/capsule.json"
          echo fixture > "$TMPDIR/capsules/$1/puzzle.gba"
        else
          ln -s "$PWD/capsules/$1" "$TMPDIR/capsules/$1"
        fi
        cd "$TMPDIR"
      fi
      archive=$(build_packaged_capsule_archive fixture "$1")
      tar -xOf "$archive" "$1/capsule.json"
      UNIVERSAL_APPS=("$1")
      build_platform_independent_direct_assets fixture > /dev/null
      tar -xOf "$TMPDIR/supported-assets-universal/$1.tar.gz" "$1/capsule.json" > "$TMPDIR/release.json"
    `, "package", game, place], { cwd: root, encoding: "utf8", env: { PATH: process.env.PATH, TMPDIR: dir, ELASTOS_BUNDLE_CID_BIN: helper } });
    assert.deepEqual(JSON.parse(manifest).requires, [{ name: "gba-emulator", kind: "capsule", cid }]);
    const release = JSON.parse(readFileSync(join(dir, "release.json"), "utf8"));
    if (game === "gba-nonogram") {
      const archive = join(dir, "supported-assets-universal", game + ".tar.gz");
      for (const name of ["LICENSE", "ATTRIBUTION.md", "nonogram.gba"]) {
        const file = execFileSync("tar", ["-xOf", archive, game + "/" + name], { maxBuffer: 4 * 1024 * 1024 });
        assert.deepEqual(file, readFileSync(new URL("capsules/" + game + "/" + name, root)));
      }
    }
    assert.equal(release.viewer, "gba-emulator");
    assert.deepEqual(release.requires, [{ name: "gba-emulator", kind: "capsule" }]);
  });
}

/** Packs in a folder of its own. `LOOK` is the one field of a manifest that cannot be read. */
function packs(t, look, body) {
  const dir = mkdtempSync(join(tmpdir(), "game-look-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
  writeFileSync(join(dir, "bundle-cid"), `#!/bin/sh\necho ${cid}\n`);
  chmodSync(join(dir, "bundle-cid"), 0o755);
  const run = spawnSync("bash", ["-euc", `
    source scripts/publish-release.sh
    eval "really_$(declare -f capsule_manifest_field)"
    capsule_manifest_field() { [[ "$2" != "$LOOK" ]] || return 3; really_capsule_manifest_field "$@"; }
    eval "really_$(declare -f resolve_capsule_dir)"
    resolve_capsule_dir() { if [[ "$1" == gba-other ]]; then echo "$TMPDIR/gba-other"; else really_resolve_capsule_dir "$@"; fi; }
    mkdir -p "$TMPDIR/emulator/gba-emulator" "$TMPDIR/support-assets-fixture"
    echo '{"name":"gba-emulator"}' > "$TMPDIR/emulator/gba-emulator/capsule.json"
    create_capsule_tar "$TMPDIR/support-assets-fixture/gba-emulator.tar.gz" "$TMPDIR/emulator" gba-emulator
    cp -R capsules/gba-nonogram "$TMPDIR/gba-other"
    sed 's/gba-nonogram/gba-other/g' capsules/gba-nonogram/capsule.json > "$TMPDIR/gba-other/capsule.json"
    ${body}
  `], { cwd: root, encoding: "utf8", env: { PATH: process.env.PATH, TMPDIR: dir, LOOK: look, ELASTOS_BUNDLE_CID_BIN: join(dir, "bundle-cid") } });
  return { ...run, cid };
}

test("a game with any name gets the emulator that it names", t => {
  const { status, stdout, stderr, cid } = packs(t, "", `
    archive=$(build_packaged_capsule_archive fixture gba-other)
    tar -xOf "$archive" gba-other/capsule.json`);
  assert.equal(status, 0, stderr);
  assert.deepEqual(JSON.parse(stdout).requires, [{ name: "gba-emulator", kind: "capsule", cid }]);
});

test("Nonogram without its player is not packed", t => {
  const { status, stderr } = packs(t, "", `
    capsule_manifest_field() { [[ "$2" == viewer ]] || really_capsule_manifest_field "$@"; }
    archive=$(build_packaged_capsule_archive fixture gba-nonogram)`);
  assert.notEqual(status, 0);
  assert.match(stderr, /gba-nonogram requires gba-emulator as its viewer/);
});

for (const [look, body] of [
  ...["type", "entrypoint", "viewer", "execution"].map(field => [field, "archive=$(build_packaged_capsule_archive fixture gba-other)"]),
  ["role", "archive=$(build_packaged_provider_capsule_metadata_archive wallet-provider)"],
  ["icon", "archive=$(build_packaged_provider_capsule_metadata_archive wallet-provider)"],
  ["runtime_abi", "apps=$(universal_component_apps)"],
]) {
  test(`a release stops when the ${look} of an app cannot be read`, t => {
    const { status, stdout } = packs(t, look, `${body}\n    echo went on`);
    assert.equal(status, 3, stdout);
    assert.doesNotMatch(stdout, /went on/);
  });
}

for (const [problem, status] of [["failed lookup", 47], ["wrong viewer", 1], ["missing viewer", 1]]) {
  test(`release stops before packing Nonogram with a ${problem}`, t => {
    const dir = mkdtempSync(join(tmpdir(), "game-refusal-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const result = spawnSync("bash", ["-euc", `
      source scripts/publish-release.sh
      mkdir -p "$TMPDIR/capsules/gba-nonogram" "$TMPDIR/support-assets-fixture"
      touch "$TMPDIR/support-assets-fixture/gba-emulator.tar.gz"
      cd "$TMPDIR"
      echo '{"external":{"gba-nonogram":{}}}' > components.json
      echo fixture > capsules/gba-nonogram/game.gba
      echo '{"type":"data","entrypoint":"game.gba"}' > capsules/gba-nonogram/capsule.json
      if [[ "$1" == "failed lookup" ]]; then
        capsule_manifest_field() {
          case "$2" in
            type) echo data ;;
            entrypoint) echo game.gba ;;
            viewer) return 47 ;;
          esac
        }
      elif [[ "$1" == "wrong viewer" ]]; then
        echo '{"type":"data","entrypoint":"game.gba","viewer":"other"}' > capsules/gba-nonogram/capsule.json
      fi
      UNIVERSAL_APPS=(gba-nonogram)
      build_platform_independent_direct_assets fixture || exit $?
    `, "package", problem], { cwd: root, encoding: "utf8", env: { PATH: process.env.PATH, TMPDIR: dir } });
    assert.equal(result.status, status, result.stderr);
    if (problem !== "failed lookup") assert.match(result.stderr, /gba-nonogram requires gba-emulator/);
    assert.equal(existsSync(join(dir, "support-assets-fixture/gba-nonogram.tar.gz")), false);
  });
}
