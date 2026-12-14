import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const scriptPath = fileURLToPath(import.meta.url);
const scriptDir = path.dirname(scriptPath);
const supervisorScript = path.join(scriptDir, "browser-vm-engine-supervisor.mjs");
const controlScript = path.join(scriptDir, "browser-vm-control-service.mjs");
const parserTest = "tests::forwarded_boot_digests_match_admitted_image";
const openSchema = "elastos.browser.vm-engine.open/v1";
const launchSchema = "elastos.browser.engine.launch-request/v1";
const planeSchema = "elastos.browser.vm-control-service.launch/v1";
const inheritedImageOverrides = [
  "ELASTOS_BROWSER_VM_KERNEL",
  "ELASTOS_BROWSER_VM_ROOTFS",
  "ELASTOS_BROWSER_VM_ROOTFS_MANIFEST",
  "ELASTOS_BROWSER_VM_INITRD",
  "ELASTOS_BROWSER_VM_INITRAMFS",
  "ELASTOS_BROWSER_VM_STATE_DIR",
  "ELASTOS_BROWSER_VM_BOOT_ARGS",
];

function clearInheritedImageOverrides(env, explicit) {
  for (const key of inheritedImageOverrides) {
    if (explicit && Object.hasOwn(explicit, key)) continue;
    delete env[key];
  }
}

if (process.argv[2] === "--launcher") {
  try {
    runLauncher();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
} else {
  main().catch((error) => {
    console.error(error instanceof Error ? error.stack || error.message : String(error));
    process.exitCode = 1;
  });
}

function sha256(file) {
  return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function forwardedLaunch(raw) {
  const forwarded = JSON.parse(raw);
  if (forwarded.schema !== openSchema) {
    throw new Error("delegateToVmControl did not post vmControlOpenRequest");
  }
  if (forwarded.control_plane?.schema !== planeSchema) {
    throw new Error("openPage did not call vmLauncherRequest");
  }
  const launch = forwarded.launch_request;
  if (!launch || launch.schema !== launchSchema) {
    throw new Error("forwarded open request has no launch_request");
  }
  return launch;
}

function admittedBoot(dataDir, launch) {
  const kernel = sha256(path.join(dataDir, "bin/vmlinux"));
  const initrd = sha256(path.join(dataDir, "bin/initrd"));
  const hashesMatch = launch.kernel_sha256 === kernel && launch.initrd_sha256 === initrd;
  if (!hashesMatch || !launch.verified_rootfs) {
    throw new Error("forwarded image does not match the admitted boot files");
  }
  return { kernel, initrd };
}

function runParser(parserBin, dataDir, raw, mode, initramfs) {
  const env = {
    ...process.env,
    ELASTOS_TEST_VM_LAUNCH_STDIN: mode,
    ELASTOS_BROWSER_VM_DATA_DIR: dataDir,
    ELASTOS_BROWSER_VM_ROOT: path.join(dataDir, "sessions"),
    ELASTOS_BROWSER_VM_SOCKET_ROOT: path.join(dataDir, "sockets"),
  };
  clearInheritedImageOverrides(env);
  if (initramfs) env.ELASTOS_BROWSER_VM_INITRAMFS = initramfs;
  const result = spawnSync(parserBin, ["--exact", parserTest, "--nocapture"], {
    input: raw,
    env,
    encoding: "utf8",
    timeout: 60000,
  });
  const text = `${result.stdout || ""}\n${result.stderr || ""}`;
  const passed = result.status === 0
    && text.includes("checked forwarded image")
    && text.includes("test result: ok. 1 passed; 0 failed;");
  if (!passed) throw new Error(`parser ${mode} failed\n${text}`);
}

function rejectSwappedInitramfs(supervisorBin, dataDir, raw, swapped) {
  const result = spawnSync(supervisorBin, [], {
    input: raw,
    env: isolatedEnv({
      ELASTOS_BROWSER_VM_DATA_DIR: dataDir,
      ELASTOS_BROWSER_VM_ROOT: path.join(dataDir, "sessions"),
      ELASTOS_BROWSER_VM_SOCKET_ROOT: path.join(dataDir, "sockets"),
      ELASTOS_BROWSER_VM_INITRAMFS: swapped,
      ELASTOS_BROWSER_VM_TRACE: "1",
    }),
    encoding: "utf8",
    timeout: 30000,
  });
  const text = `${result.stdout || ""}\n${result.stderr || ""}`;
  const traceLive = text.includes("stage=validated_request");
  const vmUnreached = !text.includes("load_vm_start") && !text.includes("start_vm_start");
  const rejected = result.status !== 0
    && text.includes("initrd_sha256")
    && text.includes("\"state\":\"did_not_act\"")
    && traceLive
    && vmUnreached;
  if (!rejected) {
    throw new Error(`production VZ supervisor did not reject the swapped initramfs\n${text}`);
  }
}

function runLauncher() {
  const parserBin = process.argv[3];
  const supervisorBin = process.argv[4];
  const dataDir = process.argv[5];
  const capturePath = process.argv[6];
  if (!parserBin || !supervisorBin || !dataDir || !capturePath) {
    throw new Error(
      "launcher mode requires the parser, VZ supervisor, data directory, and capture path",
    );
  }
  const raw = fs.readFileSync(0, "utf8");
  fs.writeFileSync(capturePath, raw);
  const launch = forwardedLaunch(raw);
  admittedBoot(dataDir, launch);
  runParser(parserBin, dataDir, raw, "admitted");
  const swapped = path.join(dataDir, "initrd-swapped");
  fs.writeFileSync(swapped, "swapped-initrd");
  runParser(parserBin, dataDir, raw, "swapped", swapped);
  rejectSwappedInitramfs(supervisorBin, dataDir, raw, swapped);
  fs.writeFileSync(`${capturePath}.ok`, "ok");
}

function isolatedEnv(extra) {
  const env = { ...process.env, ...extra };
  for (const key of [
    "ELASTOS_UPDATE_PARENT_PIPE",
    "ELASTOS_BROWSER_HELPER_GROUP_OWNER",
    "ELASTOS_BROWSER_ENGINE_REQUEST",
    "ELASTOS_BROWSER_VM_OPEN_REQUEST",
    "ELASTOS_BROWSER_VM_PREWARM_CONTROL_SERVICE",
    "ELASTOS_BROWSER_VM_VZ_SUPERVISOR",
    "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER",
    "ELASTOS_BROWSER_VM_CONTROL_SERVICE",
    "ELASTOS_TEST_VM_LAUNCH_STDIN",
  ]) {
    delete env[key];
  }
  clearInheritedImageOverrides(env, extra);
  return env;
}

function readLaunch() {
  const fromEnv = process.env.ELASTOS_BROWSER_ENGINE_REQUEST;
  if (typeof fromEnv === "string" && fromEnv.trim() !== "") {
    return { raw: fromEnv, privateStdin: false };
  }
  return { raw: fs.readFileSync(0, "utf8"), privateStdin: true };
}

function startControl(socket, parserBin, supervisorBin, dataDir, capturePath) {
  const config = {
    schema: "elastos.browser.vm-control-service.config/v1",
    control_socket_path: socket,
    launcher_program: process.execPath,
    launcher_args: [
      scriptPath,
      "--launcher",
      parserBin,
      supervisorBin,
      dataDir,
      capturePath,
    ],
    persistent_launcher: true,
    max_active_pages: 1,
    launch_timeout_ms: 70000,
  };
  const child = spawn(process.execPath, [controlScript], {
    env: isolatedEnv({
      ELASTOS_BROWSER_VM_CONTROL_SERVICE_CONFIG: JSON.stringify(config),
      ELASTOS_BROWSER_VM_DATA_DIR: dataDir,
      ELASTOS_BROWSER_VM_ROOT: path.join(dataDir, "sessions"),
      ELASTOS_BROWSER_VM_SOCKET_ROOT: path.join(dataDir, "sockets"),
    }),
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk.toString("utf8");
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString("utf8");
  });
  const ready = new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`control service did not become ready\n${stderr}\n${stdout}`));
    }, 15000);
    const finish = (error) => {
      clearTimeout(timer);
      if (error) reject(error);
      else resolve();
    };
    child.stdout.on("data", () => {
      if (stdout.includes("elastos.browser.vm-control-service.ready/v1")) finish();
    });
    child.once("exit", (code, signal) => {
      const detail = `control service exited ${code ?? signal} before ready\n${stderr}\n${stdout}`;
      finish(new Error(detail));
    });
  });
  return { child, ready, log: () => `${stderr}\n${stdout}` };
}

function startSupervisor(socket, dataDir, launch, privateStdin) {
  const env = isolatedEnv({
    ELASTOS_BROWSER_VM_CONTROL_SOCKET: socket,
    ELASTOS_BROWSER_VM_DATA_DIR: dataDir,
    ELASTOS_BROWSER_VM_ROOT: path.join(dataDir, "sessions"),
    ELASTOS_BROWSER_VM_SOCKET_ROOT: path.join(dataDir, "sockets"),
    ELASTOS_BROWSER_VM_AUTO_START_CONTROL_SERVICE: "0",
    ELASTOS_BROWSER_VM_ENGINE_TIMEOUT_MS: "80000",
  });
  if (!privateStdin) env.ELASTOS_BROWSER_ENGINE_REQUEST = launch.raw.trim();
  const child = spawn(process.execPath, [supervisorScript], {
    env,
    stdio: [privateStdin ? "pipe" : "ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk.toString("utf8");
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString("utf8");
  });
  if (privateStdin) child.stdin.end(`${launch.raw.trim()}\n`);
  const done = new Promise((resolve) => {
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
    }, 90000);
    const finish = (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr });
    };
    child.once("error", (error) => {
      stderr += `\n${error.message}`;
      finish(1, null);
    });
    child.once("close", (code, signal) => finish(code, signal));
  });
  return { child, done };
}

function stop(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  child.kill("SIGTERM");
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      resolve();
    }, 2000);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

function cleanup(socket, capturePath) {
  for (const file of [
    socket,
    `${socket}.identity.json`,
    `${socket}.launch-reconciliations.json`,
    `${socket}.start.lock`,
    capturePath,
    `${capturePath}.ok`,
  ]) {
    try {
      fs.rmSync(file, { force: true });
    } catch {
      // The temp directory owner removes anything still present.
    }
  }
}

async function main() {
  const [parserBin, supervisorBin, dataDir] = process.argv.slice(2);
  if (!parserBin || !supervisorBin || !dataDir) {
    throw new Error("usage: browser-vm-image-launch.integration.mjs <parser> <supervisor> <data>");
  }
  const suffix = crypto.randomBytes(4).toString("hex");
  const socket = `/tmp/elastos-bvm-joined-${process.pid}-${suffix}.sock`;
  const capturePath = path.join(
    dataDir,
    `forwarded-${process.pid}-${crypto.randomBytes(4).toString("hex")}.json`,
  );
  let control;
  let supervisor;
  try {
    const launch = readLaunch();
    const request = JSON.parse(launch.raw);
    const admitted = admittedBoot(dataDir, request);
    fs.mkdirSync(path.join(dataDir, "sessions"), { recursive: true });
    fs.mkdirSync(path.join(dataDir, "sockets"), { recursive: true });
    fs.rmSync(capturePath, { force: true });
    fs.rmSync(`${capturePath}.ok`, { force: true });
    control = startControl(socket, parserBin, supervisorBin, dataDir, capturePath);
    await control.ready;
    supervisor = startSupervisor(socket, dataDir, launch, launch.privateStdin);
    const result = await supervisor.done;
    const supervisorLog = `${result.stderr || ""}\n${result.stdout || ""}`.slice(-4000);
    if (!fs.existsSync(capturePath)) {
      throw new Error(
        `production forward did not reach openPage\n${control.log()}\n${supervisorLog}`,
      );
    }
    const captured = fs.readFileSync(capturePath, "utf8");
    const forwarded = forwardedLaunch(captured);
    const sameHashes = forwarded.kernel_sha256 === request.kernel_sha256
      && forwarded.initrd_sha256 === request.initrd_sha256;
    if (!sameHashes) {
      throw new Error("openPage forwarded different boot hashes than delegateToVmControl received");
    }
    if (!fs.existsSync(`${capturePath}.ok`)) {
      throw new Error(`forwarded image was not accepted by the VZ parser\n${supervisorLog}`);
    }
    if (!fs.existsSync(supervisorBin)) throw new Error("VZ supervisor binary is missing");
    console.error(JSON.stringify({
      schema: "elastos.browser.engine.launch-error/v1",
      code: "image_preflight_checked",
      message: JSON.stringify({
        kernel_sha256: admitted.kernel,
        initrd_sha256: admitted.initrd,
      }),
    }));
    process.exitCode = 1;
  } finally {
    if (supervisor) await stop(supervisor.child);
    if (control) await stop(control.child);
    cleanup(socket, capturePath);
  }
}
