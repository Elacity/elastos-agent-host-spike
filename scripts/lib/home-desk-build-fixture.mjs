// An old program at the usual path and a new one named by a simulated Cargo build.
import childProcess from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

export function fakeCargo(t) {
  const target = mkdtempSync(join(tmpdir(), "desk-view-"));
  const { HOME_DESK_VIEW, CARGO_TARGET_DIR } = process.env;
  const prior = { HOME_DESK_VIEW, CARGO_TARGET_DIR };
  process.env.CARGO_TARGET_DIR = target;
  delete process.env.HOME_DESK_VIEW;
  mkdirSync(join(target, "debug/examples"), { recursive: true });
  const old = join(target, "debug/examples/lines");
  const current = join(target, "current");
  writeFileSync(old, "old");
  writeFileSync(current, "current");
  const report = { reason: "compiler-artifact", manifest_path: join(import.meta.dirname, "../../capsules/home-desk/Cargo.toml"),
    target: { name: "lines", kind: ["example"] }, executable: current };
  const build = t.mock.method(childProcess, "spawnSync", () => ({ status: 0, stdout: JSON.stringify(report) }));
  syncBuiltinESMExports();
  t.after(() => {
    build.mock.restore();
    syncBuiltinESMExports();
    for (const name of ["HOME_DESK_VIEW", "CARGO_TARGET_DIR"]) {
      if (prior[name] !== undefined) process.env[name] = prior[name];
      else delete process.env[name];
    }
    rmSync(target, { recursive: true });
  });
  return { old, current, build, report };
}
