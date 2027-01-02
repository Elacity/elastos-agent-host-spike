// Run against the private release stage or source-home install, before hashing
// its capsule. An operator supplies the project ID through a provisioned file.
// With --check it only reads that file, so a release without it stops before it builds.
import { readFile, writeFile, chmod, mkdir } from "node:fs/promises";
import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const check = process.argv[2] === "--check";
const capsule = resolve(process.argv[2]);
const operator = process.env.ELASTOS_WALLETCONNECT_PROJECT_FILE;
let projectId = "";
if (operator || check) {
  projectId = (await readFile(operator ?? "", "utf8").catch(() => "")).trim();
  if (!/^[A-Za-z0-9_-]{8,128}$/.test(projectId)) {
    console.error("The WalletConnect project number is missing or not valid: set ELASTOS_WALLETCONNECT_PROJECT_FILE to the file that holds it, or people lose WalletConnect with this release.");
    process.exit(1);
  }
}
if (operator && !check) {
  // Home still reads the reviewed adapter pin in connector.json. For a
  // component, check the original bytes here and ship only the config.
  const card = await readFile(resolve(capsule, "capsule.json"), "utf8").catch(error => {
    // A standalone adapter stage has only vendor/.
    if (error.code === "ENOENT") return "{}";
    throw error;
  });
  const vendor = JSON.parse(card).execution === "component"
    ? fileURLToPath(new URL("../capsules/wallet-walletconnect/vendor/", import.meta.url))
    : resolve(capsule, "vendor");
  const manifest = JSON.parse(await readFile(resolve(vendor, "adapter.json"), "utf8"));
  const sdk = await readFile(resolve(vendor, "reown-appkit.js"));
  if (manifest.sdk_package !== "@walletconnect/ethereum-provider"
      || manifest.sdk_version !== "2.23.9"
      || manifest.sdk_sha256 !== createHash("sha256").update(sdk).digest("hex")) {
    throw new Error("WalletConnect reviewed adapter hash mismatch");
  }
  await mkdir(resolve(capsule, "vendor"), { recursive: true });
  const configPath = resolve(capsule, "vendor/connector.json");
  // Reused staging trees can contain a config with older permissions.
  await chmod(configPath, 0o600).catch(error => { if (error.code !== "ENOENT") throw error; });
  await writeFile(configPath, JSON.stringify({
    schema: "elastos.walletconnect.connector/v1", project_id: projectId,
    sdk_package: manifest.sdk_package, sdk_version: manifest.sdk_version, sdk_sha256: manifest.sdk_sha256,
  }, null, 2) + "\n", { mode: 0o600 });
  await chmod(configPath, 0o600);
}
