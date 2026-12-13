import crypto from "node:crypto";
import fs from "node:fs";
import { spawnSync } from "node:child_process";
import { validateLaunchRequest, vmControlOpenRequest } from "./browser-vm-engine-supervisor.mjs";
import { validateVmOpenRequest, vmLauncherRequest } from "./browser-vm-control-service.mjs";

const [parserBin, supervisorBin, dataDir] = process.argv.slice(2);
const launch = JSON.parse(fs.readFileSync(0, "utf8"));
validateLaunchRequest(launch);
const open = vmControlOpenRequest(launch, "darwin-arm64");
validateVmOpenRequest(open);
const launcher = vmLauncherRequest(open);
const sha256 = (file) => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const kernel = sha256(`${dataDir}/bin/vmlinux`);
const initrd = sha256(`${dataDir}/bin/initrd`);
if (launch.kernel_sha256 !== kernel || launch.initrd_sha256 !== initrd || !launch.verified_rootfs) {
  throw new Error("forwarded image does not match the admitted boot files");
}
const base = {
  ...process.env,
  ELASTOS_BROWSER_VM_DATA_DIR: dataDir,
  ELASTOS_BROWSER_VM_ROOT: `${dataDir}/sessions`,
  ELASTOS_BROWSER_VM_SOCKET_ROOT: `${dataDir}/sockets`,
};
function parser(mode, initramfs) {
  const env = { ...base, ELASTOS_TEST_VM_LAUNCH_STDIN: mode };
  if (initramfs) env.ELASTOS_BROWSER_VM_INITRAMFS = initramfs;
  const result = spawnSync(parserBin, [
    "--exact", "tests::boot_files_require_matching_launch_digests", "--nocapture",
  ], { input: JSON.stringify(launcher), env, encoding: "utf8", timeout: 60000 });
  const text = `${result.stdout || ""}\n${result.stderr || ""}`;
  const passed = result.status === 0
    && text.includes("checked forwarded image")
    && text.includes("test result: ok. 1 passed; 0 failed;");
  if (!passed) throw new Error(`parser ${mode} failed\n${text}`);
}
parser("admitted");
const swapped = `${dataDir}/initrd-swapped`;
fs.writeFileSync(swapped, "swapped-initrd");
parser("swapped", swapped);
if (!fs.existsSync(supervisorBin)) throw new Error("VZ supervisor binary is missing");
console.error(JSON.stringify({
  schema: "elastos.browser.engine.launch-error/v1",
  code: "image_preflight_checked",
  message: JSON.stringify({ kernel_sha256: launch.kernel_sha256, initrd_sha256: launch.initrd_sha256 }),
}));
process.exit(1);
