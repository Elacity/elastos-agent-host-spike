// The start of Browser's machine, run without a machine. Each helper of the start
// comes late, and the start waits for it within one bound for the whole start.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import vm from "node:vm";

const here = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
const recipe = here("./stage-browser-vm-target.sh");
const builder = here("./build-browser-vm-rootfs.sh");

function between(text, from, to) {
  const start = text.indexOf(from);
  assert.ok(start >= 0, `missing ${from}`);
  const end = text.indexOf(to, start + from.length);
  assert.ok(end > start, `missing ${to}`);
  return text.slice(start, end);
}
const after = (text, from, to) => between(text, from, to).slice(from.length);
const guest = (name) => after(recipe, `cat > "$staging_dir/opt/elastos/bin/${name}" <<'SH'\n`, `\nSH\nchmod 755 "$staging_dir/opt/elastos/bin/${name}"`);
const init = guest("browser-vm-init");
const start = guest("browser-vm-selkies-start");
const initrd = after(builder, `cat > "$initrd_dir/init" <<'SH'\n`, `\nSH\nchmod 755 "$initrd_dir/init"`);
const helper = init.includes("<<'START'\n") ? after(init, "<<'START'\n", "\nSTART\n") : "";

// The machine's own places, moved into the folder of one test.
const moved = (text) => text
  .replace(/(?<![\w$])\/(run\/elastos|var\/log\/elastos|var\/lib\/elastos|opt\/elastos|proc\/uptime|sys\/class\/net|dev\/vd[ab]|dev\/kmsg|tmp\/\.X)/g, "$T/$1")
  .replace(/\[ -b /g, "[ -e ")
  .replace(/\[ ! -b /g, "[ ! -e ");
// Inside a quoted here document the shell fills in nothing.
const filled = (text, T) => text.replaceAll("$T/", `${T}/`);

// A clock that only moves when the start sleeps, in tenths of a second: a whole
// second for each short sleep.
const CLOCK = `
sleep() {
  read -r TICKS <"$T/clock"
  case "$1" in 0.*) TICKS=$((TICKS + 10)) ;; *) TICKS=$((TICKS + $1 * 10)) ;; esac
  echo "$TICKS" >"$T/clock"
  echo "$((TICKS / 10)).$((TICKS % 10))0 0.00" >"$T/proc/uptime"
  [ "$TICKS" -lt 3000 ] || { echo "the start waits without end" >&2; exit 99; }
  if [ "$TICKS" -ge "$LATE" ]; then arrive; fi
}
arrive() { :; }
`;

// Node with the same clock: each timer moves it on at once.
const NODE_CLOCK = `
const fs = require("node:fs");
const T = process.env.T, LATE = Number(process.env.LATE);
const ticks = () => Number(fs.readFileSync(T + "/clock", "utf8"));
const real = Date.now();
Date.now = () => real + ticks() * 100;
const later = globalThis.setTimeout;
globalThis.setTimeout = (run, ms = 0, ...rest) => later(() => {
  const next = ticks() + 10;
  fs.writeFileSync(T + "/clock", next + "\\n");
  fs.writeFileSync(T + "/proc/uptime", Math.floor(next / 10) + "." + (next % 10) + "0 0.00\\n");
  if (next > 3000) process.exit(99);
  if (next >= LATE && process.env.ARRIVE) fs.writeFileSync(process.env.ARRIVE, process.env.ARRIVES);
  run(...rest);
}, 0);
`;

// busybox timeout runs its command; busybox wget asks with curl and tells the status as busybox does.
const BUSYBOX = `#!/bin/sh
case "$1" in
  timeout) [ "$2" != -k ] || shift 2; echo "$2" >"$T/asked"; shift 2; exec "$@" ;;
  wget)
    for url; do :; done
    read -r t <"$T/clock"
    case "$url" in *"$SLOW_HTTP") [ "$t" -ge "$LATE" ] || { echo "wget: can't connect" >&2; exit 1; } ;; esac
    status=$(curl -s -o /dev/null -w '%{http_code}' "$url") || exit 1
    echo "  HTTP/1.1 $status Seen" >&2
    [ "$status" = 200 ]
    ;;
  *) echo "$*" >>"$T/did" ;;
esac
`;

const SOCKET = (path) => `python3 -c 'import socket,sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "${path}"`;

function machine(late, body, { files = {}, env = {} } = {}) {
  const T = mkdtempSync("/tmp/w14-");
  try {
    for (const dir of ["run/elastos", "var/log/elastos", "opt/elastos/bin", "proc", "sys/class/net/lo", "dev", "tmp/.X11-unix", "bin"]) {
      mkdirSync(join(T, dir), { recursive: true });
    }
    writeFileSync(join(T, "clock"), "0\n");
    writeFileSync(join(T, "proc/uptime"), "0.00 0.00\n");
    writeFileSync(join(T, "clock.cjs"), NODE_CLOCK);
    writeFileSync(join(T, "opt/elastos/bin/node"), `#!/bin/sh\nexec "${process.execPath}" --require "$T/clock.cjs" "$@"\n`, { mode: 0o755 });
    writeFileSync(join(T, "bin/busybox"), BUSYBOX, { mode: 0o755 });
    for (const [name, text] of Object.entries(files)) {
      writeFileSync(join(T, name), filled(text, T), { mode: name.startsWith("bin/") || name.startsWith("opt/") ? 0o755 : 0o644 });
    }
    writeFileSync(join(T, "run/elastos/browser-start.sh"), filled(moved(helper), T));
    const script = `set -eu\nPATH="$T/bin:$PATH"\n${CLOCK}\n. "$T/run/elastos/browser-start.sh"\n${helper ? "start_bound" : ""}\n${filled(body, T)}\necho THROUGH`;
    const { ARRIVE_AT, ...rest } = env;
    const result = spawnSync("bash", ["-c", script], {
      encoding: "utf8", timeout: 60_000, detached: true,
      env: { PATH: process.env.PATH, HOME: T, T, LATE: String(late * 10), ...rest, ...(ARRIVE_AT ? { ARRIVE: join(T, ARRIVE_AT) } : {}) },
    });
    try { process.kill(-result.pid, "SIGKILL"); } catch {}
    assert.ifError(result.error);
    const read = (name) => (existsSync(join(T, name)) ? readFileSync(join(T, name), "utf8").trim() : "");
    return {
      ...result, seconds: Number(read("clock")) / 10, failed: read("run/elastos/browser-start-failed"),
      did: read("did"), kmsg: read("dev/kmsg"), config: read("run/elastos/browser-selkies-control.json"),
    };
  } finally {
    rmSync(T, { recursive: true, force: true });
  }
}

const RECEIPT = JSON.stringify({
  schema: "elastos.browser.vm-runtime-relay.ready/v1", network_mode: "runtime_net_only", direct_network: false,
  transport: "vsock_listen", guest_listener: { kind: "unix_socket", path: "/run/elastos/browser-exit.sock" },
});
const PROXY = JSON.stringify({ schema: "elastos.browser.native-proxy-engine.ready/v1", proxy_url: "http://127.0.0.1:39057" });
const HELPER = "/bin/sleep 30 >/dev/null 2>&1 &";
const PULSE = `arrive() { [ "$SLOW" != pulse ] || [ -S "$PULSE_RUNTIME_PATH/native" ] || ${SOCKET("$PULSE_RUNTIME_PATH/native")}; }`;

const audio = between(start, "start_browser_audio_stack() {", "\ndump_browser_audio_graph() {");
const audioFiles = {
  "clock.sh": `${CLOCK}\n${PULSE}\n`,
  // The sound session runs up to its wait before the start goes on.
  "bin/dbus-run-session": `#!/bin/bash
( . "$T/clock.sh"; wait() { [ "$SLOW" = pulse ] || ${SOCKET("$PULSE_RUNTIME_PATH/native")}; exit 0; }; eval "$4" ) || { : >"$T/session"; exit 1; }
: >"$T/session"
exec /bin/sleep 30
`,
  "bin/pipewire": "#!/bin/sh\nexec /bin/sleep 30\n",
  "bin/wireplumber": "#!/bin/sh\nexec /bin/sleep 30\n",
  "bin/pipewire-pulse": "#!/bin/sh\nexec /bin/sleep 30\n",
  "bin/pw-cli": `#!/bin/sh
read -r t <"$T/clock"
on() { [ "$SLOW" != "$1" ] || [ "$t" -ge "$LATE" ]; }
case "$*" in
  "info 0") on pipewire ;;
  "ls Client") on wireplumber && echo WirePlumber ;;
  "ls Node") on sink && echo auto_null ;;
esac
`,
};
// The start and the sound session take turns on the one clock.
const sound = (slow) => ({
  step: "sound",
  body: `ELASTOS_BROWSER_VM_LOG_DIR="$T/var/log/elastos" XDG_RUNTIME_DIR="$T/run/elastos/r"
PULSE_RUNTIME_PATH="$XDG_RUNTIME_DIR/p"
export XDG_RUNTIME_DIR PULSE_RUNTIME_PATH
configure_browser_wireplumber_headless() { :; }
${PULSE}
eval "tick() $(declare -f sleep | tail -n +2)"
sleep() { while [ ! -e "$T/session" ]; do /bin/sleep 0.01; done; [ -s "$T/run/elastos/browser-start-failed" ] || tick "$1"; }
${moved(audio)}
start_browser_audio_stack`,
  files: audioFiles,
  env: { SLOW: slow },
});

// Pages, picture and control answer on real sockets of this test.
const SERVERS = `
const http = require("node:http"), fs = require("node:fs");
const T = process.env.T;
const serve = (where, done, status = 200) => {
  const s = http.createServer((q, r) => {
    const late = q.url === process.env.SLOW_HTTP && Number(fs.readFileSync(T + "/clock", "utf8")) < Number(process.env.LATE);
    r.statusCode = late ? 503 : status;
    r.end("{}");
  });
  s.listen(where, () => done(s.address()));
};
serve({ host: "127.0.0.1", port: 0 }, (pages) => serve({ host: "127.0.0.1", port: 0 }, (picture) => serve(T + "/run/elastos/c.sock", () => {
  fs.writeFileSync(T + "/ports", pages.port + " " + picture.port + "\\n");
}), 401));
setTimeout(() => process.exit(0), 30000);
`;
const stack = (step, path) => ({
  step,
  body: `ELASTOS_BROWSER_VM_CONTROL_SOCKET="$T/run/elastos/c.sock" ELASTOS_BROWSER_VM_LOG_DIR="$T/var/log/elastos"
dump_browser_logs() { :; }
"${process.execPath}" "$T/servers.cjs" >/dev/null 2>&1 &
while [ ! -s "$T/ports" ]; do /bin/sleep 0.02; done
read -r pages picture <"$T/ports"
echo "$$ $pages" >"$T/run/elastos/browser-pages.pid"
echo "$$ $picture" >"$T/run/elastos/browser-picture.pid"
echo '{"schema":"elastos.browser.selkies-control.ready/v1"}' >"$ELASTOS_BROWSER_VM_LOG_DIR/browser-vm-selkies-control.log"
${HELPER}
${moved(between(init, 'echo "$!" >/run/elastos/browser-selkies-control.pid', 'rootfs_checkpoint "browser control socket present"'))}`,
  files: { "servers.cjs": SERVERS },
  env: { SLOW_HTTP: path },
});

const STEPS = {
  "image disk": {
    bound: 70,
    body: `initrd_log() { echo "$*" >&2; }
arrive() { : >"$T/dev/vda"; }
${moved(between(initrd, 'initrd_log "module load pass complete"', "if ! mount -t ext4"))}`,
  },
  "private link": {
    step: "link",
    body: `arrive() { mkdir -p "$T/sys/class/net/eth0"; }
${moved(between(init, 'ELASTOS_BROWSER_VM_NET_IFACE=""', 'ip_cmd link set "$ELASTOS_BROWSER_VM_NET_IFACE" up'))}`,
  },
  "first link": {
    step: "link",
    body: `ELASTOS_BROWSER_VM_BOOTSTRAP_SOCKET="$T/run/elastos/b.sock"
ELASTOS_BROWSER_VM_BOOTSTRAP_RELAY_PID=$$
arrive() { [ -S "$ELASTOS_BROWSER_VM_BOOTSTRAP_SOCKET" ] || { ${SOCKET("$ELASTOS_BROWSER_VM_BOOTSTRAP_SOCKET")}; echo '{}' >"$T/run/elastos/browser-vm-bootstrap-relay.ready"; }; }
${moved(after(init, 'ELASTOS_BROWSER_VM_BOOTSTRAP_RELAY_PID="$!"\n', 'rootfs_mark "VZ bootstrap helper starting'))}`,
  },
  "link": {
    step: "link",
    body: `${moved(between(init, "wait_for_runtime_relay_ready() {", "\ndump_browser_logs() {"))}
relay_start_failure() { echo "$1 relay startup failed" >&2; }
relay_console_log() { :; }
${HELPER}
: >"$T/run/elastos/ready"
arrive() { printf '%s\\n' "$RECEIPT" >"$T/run/elastos/ready"; }
wait_for_runtime_relay_ready "ordinary runtime" "$!" "$T/run/elastos/ready" "$T/log" unix_socket /run/elastos/browser-exit.sock`,
    env: { RECEIPT },
  },
  "profile disk": {
    step: "profile",
    body: `${moved(between(start, "mount_browser_profile_disk() {", 'mkdir -p "$mount_dir"'))}
}
arrive() { : >"$T/dev/vdb"; }
mount_browser_profile_disk key`,
  },
  "display": {
    step: "display",
    body: `DISPLAY=:40 ELASTOS_BROWSER_VM_LOG_DIR="$T/var/log/elastos"
selkies_checkpoint() { :; }
Xvfb() { exec /bin/sleep 30; }
${SOCKET("$T/tmp/.X11-unix/X40")}
${moved(between(start, 'selkies_checkpoint "starting xvfb"', "/opt/elastos/bin/node --input-type=module"))}`,
    // The socket is there at once; the display answers late.
    files: { "bin/xrandr": `#!/bin/sh\nread -r t <"$T/clock"\n[ "$t" -ge "$LATE" ]\n` },
  },
  "sound server": sound("pipewire"),
  "sound session": sound("wireplumber"),
  "sound socket": sound("pulse"),
  "sound sink": sound("sink"),
  "page proxy": {
    step: "pages",
    body: `ELASTOS_BROWSER_VM_LOG_DIR="$T/var/log/elastos" ELASTOS_BROWSER_VM_CDP_PORT=9222
/bin/sleep 30 >"$ELASTOS_BROWSER_VM_LOG_DIR/browser-vm-native-proxy.log" 2>&1 &
${moved(after(start, 'browser-vm-chromium.log" &\n', 'selkies_checkpoint "native proxy ready"'))}
[ "$ELASTOS_BROWSER_NATIVE_PROXY_URL" = http://127.0.0.1:39057 ]`,
    env: { ARRIVES: `${PROXY}\n`, ARRIVE_AT: "var/log/elastos/browser-vm-native-proxy.log" },
  },
  "pages": stack("pages", "/json/version"),
  "picture": stack("picture", "/health"),
  "control": stack("control", "/status"),
};

for (const [name, step] of Object.entries(STEPS)) {
  test(`${name}: a helper that comes late is waited for`, () => {
    const result = machine(45, step.body, step);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /THROUGH/);
    assert.ok(result.seconds >= 45, `${name} went on after ${result.seconds} s`);
  });
  test(`${name}: a helper that never comes ends at the one bound`, () => {
    const result = machine(250, step.body, step);
    assert.equal(result.status, 1, result.stderr);
    const bound = step.bound ?? 100;
    assert.ok(result.seconds >= bound && result.seconds < bound + 1, `${name} ended after ${result.seconds} s`);
    if (step.step) assert.equal(result.failed, step.step);
    else assert.match(result.stderr, /start step image failed/);
  });
}

test("the image disk is waited for within the time that Home gives", () => {
  const host = here("../../elastos/crates/elastos-vz/src/bin/browser-vz-engine-supervisor/unix.rs");
  const limits = between(host, "impl StartupStepTimeouts {", "transport_bootstrap: limit(");
  const given = Number(limits.match(/env_u32\(name, ([\d_]+)\)/)[1].replaceAll("_", "")) / 1000;
  // What the machine spent before it looks for the disk counts too.
  const result = machine(250, `sleep 20\n${STEPS["image disk"].body}`);
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /start step image failed/);
  assert.ok(result.seconds <= given - 10, `the disk had ${result.seconds} s of ${given} s`);
});

test("the steps share one bound", () => {
  const result = machine(0, `sleep 60
start_wait display "" false || true
start_wait sound "" false || true`);
  assert.equal(result.seconds, 100);
  assert.equal(result.failed, "display");
});

test("a helper that ended is not waited for", () => {
  const result = machine(0, `true & gone=$!
wait "$gone"
start_wait display "$gone" false`);
  assert.equal(result.status, 1);
  assert.equal(result.seconds, 0);
  assert.equal(result.failed, "display");
});

test("the bound begins again when Home waits for the page", () => {
  const handshake = between(init, 'wait "$ELASTOS_BROWSER_VM_BOOTSTRAP_RELAY_PID"', "read_vz_authority_field() {");
  const result = machine(0, `sleep 80
true & ELASTOS_BROWSER_VM_BOOTSTRAP_RELAY_PID=$!
${moved(handshake)}
[ "$ELASTOS_BROWSER_VM_START_TELLS" = 1 ]
start_wait link "" false || true`);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.seconds, 180);
});

test("the picture's offer has what is left of the start", () => {
  const config = moved(between(start, 'selkies_checkpoint "selkies service started"', 'selkies_checkpoint "control config written"'));
  const run = (spent) => machine(0, `selkies_checkpoint() { :; }
for name in CONTROL_SOCKET SELKIES_PORT CDP_PORT CDP_TIMEOUT_MS SELKIES_AUTH_USER SELKIES_AUTH_PASSWORD WIDTH HEIGHT; do eval "ELASTOS_BROWSER_VM_$name=1"; done
ELASTOS_BROWSER_NATIVE_PROXY_URL=http://127.0.0.1:1
echo '[]' >"$T/run/elastos/browser-ice-servers.json"
${HELPER}
sleep ${spent}
${config}`);
  const early = JSON.parse(run(30).config);
  assert.equal(early.signal_timeout_ms, 70000);
  assert.equal(early.connect_timeout_ms, 70000);
  // Later input keeps the time it had.
  assert.equal(JSON.parse(run(95).config).signal_timeout_ms, 20000);
});

test("the display's size is set within what is left of the start", () => {
  const geometry = moved(between(start, "/opt/elastos/bin/node --input-type=module", 'selkies_checkpoint "xvfb ready"'));
  const result = machine(0, `ELASTOS_BROWSER_VM_WIDTH=1280 ELASTOS_BROWSER_VM_HEIGHT=720
sleep 40
${geometry}`, {
    files: {
      "opt/elastos/bin/browser-selkies-control-service.mjs": `export async function applyBrowserDisplayMode(w, h, run) { await run("xrandr", ["--current"]); }`,
      "opt/elastos/bin/node": `#!/bin/sh\nexec "${process.execPath}" --require "$T/seen.cjs" "$@"\n`,
      "seen.cjs": `const c = require("node:child_process"), f = require("node:fs"), e = c.execFile;
c.execFile = (p, a, o, d) => { f.writeFileSync(process.env.T + "/did", String(o.timeout)); return e(p, a, o, d); };
require("node:module").syncBuiltinESMExports();`,
      "bin/xrandr": "#!/bin/sh\necho ok\n",
    },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.did, "60000");
});

test("a start that failed ends in order and names its step", () => {
  const end = moved(between(init, "end_failed_start() {", "\non_exit() {"));
  const result = machine(0, `set +e
rootfs_mark() { :; }
kill() { if [ "$1" = -0 ]; then command kill "$@"; else echo "kill $*" >>"$T/did"; fi; }
sync() { echo sync >>"$T/did"; }
umount() { echo "umount \${1##*/}" >>"$T/did"; }
ELASTOS_BROWSER_VM_CONTROL_BRIDGE_PORT=19092 ELASTOS_BROWSER_VM_START_TELLS=1
echo sound >"$T/run/elastos/browser-start-failed"
${end}
end_failed_start >/dev/null 2>&1`, {
    files: {
      "opt/elastos/bin/browser-vm-guest-control-bridge": `#!${process.execPath}
const http = require("node:http"), fs = require("node:fs");
const c = JSON.parse(process.env.ELASTOS_BROWSER_VM_CONTROL_BRIDGE_CONFIG);
const ask = () => {
  const q = http.request({ socketPath: c.guest_control_socket_path, method: "POST", path: "/pages" }, (r) => {
    let b = ""; r.on("data", (d) => (b += d));
    r.on("end", () => fs.appendFileSync(process.env.T + "/did", [c.max_sessions, c.transport.port, r.statusCode, r.headers["content-length"] === String(b.length), JSON.parse(b).error].join(" ") + "\\n"));
  });
  q.on("error", () => setTimeout(ask, 20));
  q.end("{}");
};
ask();
`,
    },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.did.split("\n"), [
    "kill -TERM -1", "kill -KILL -1", "sync", "umount browser-profile-disk",
    "1 19092 503 true Browser start step failed: sound",
  ]);
  assert.match(result.kmsg, /start step sound failed/);
  const exit = between(init, "on_exit() {", "trap on_exit EXIT");
  assert.match(exit, /\[ "\$status" -ne 0 \] && \[ "\$\$" = 1 \] && \[ -z "\$\{ELASTOS_BROWSER_VM_CONTROL_BRIDGE_PID:-\}" \]; then\n\s+end_failed_start\n\s+sync\n\s+busybox poweroff -f/);
});

test("a Linux start without the VZ way names the step that failed", async (t) => {
  const end = moved(between(init, "end_failed_start() {", "\non_exit() {"));
  const guestEnd = machine(0, `set +e
rootfs_mark() { :; }
kill() { :; }
sync() { :; }
umount() { :; }
echo display >"$T/run/elastos/browser-start-failed"
${end}
end_failed_start >/dev/null 2>&1`);
  assert.equal(guestEnd.status, 0, guestEnd.stderr);
  const T = mkdtempSync("/tmp/w14-");
  t.after(() => rmSync(T, { recursive: true, force: true }));
  const serialLog = join(T, "serial.log");
  const launcher = here("../browser-vm-local-crosvm-launcher.mjs");
  const context = vm.createContext({
    fs: { readFileSync }, process: { env: { ELASTOS_BROWSER_VM_CONTROL_READY_TIMEOUT_MS: "20" } },
    httpJsonUnix: async () => { throw new Error("connect ENOENT"); },
    setTimeout: (run) => setTimeout(run, 5),
  });
  const wait = vm.runInContext(`${between(launcher, "function tailFile(", "\nfunction headerLines(")}
${between(launcher, "async function waitForGuestControl(", "\nfunction guestControlOpenRequest(")}
waitForGuestControl`, context);
  for (const exitCode of [0, null]) {
    writeFileSync(serialLog, `[   35.1] ${guestEnd.kmsg.replace(/^<\d>/, "")}\r\n[   37.6] reboot: Power down\r\n`);
    await assert.rejects(wait({ controlSocketPath: "c", crosvmChild: { exitCode, signalCode: null }, serialLog, crosvmLog: join(T, "none") }),
      { message: "Browser start step failed: display" });
  }
  writeFileSync(serialLog, "[   1.0] Linux version\r\n");
  await assert.rejects(wait({ controlSocketPath: "c", crosvmChild: { exitCode: 1, signalCode: null }, serialLog, crosvmLog: join(T, "none") }),
    /crosvm exited before Browser control became ready/);
});

test("a slow answer has what is left of the start", () => {
  const result = machine(0, `sleep 40
start_wait display "" start_probe true
cat "$T/asked" >>"$T/did"
sleep 70
start_probe true
cat "$T/asked" >>"$T/did"`);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.did.split("\n"), ["60", "1"]);
});

test("the parts of the stack are asked without a new Node", () => {
  const step = stack("pages", "/none");
  const result = machine(0, step.body, {
    ...step,
    files: { ...step.files, "opt/elastos/bin/node": "#!/bin/sh\necho node >>\"$T/did\"\nexit 1\n" },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.did, "");
});

test("the step that failed is ready to be told before Home is let in", () => {
  const end = moved(between(init, "end_failed_start() {", "\non_exit() {"));
  const python = spawnSync("sh", ["-c", "command -v python3"], { encoding: "utf8" }).stdout.trim();
  const late = (program) => `#!/bin/sh\n/bin/sleep 0.3\nexec ${program} "$@"\n`;
  const result = machine(0, `set +e
rootfs_mark() { :; }
kill() { [ "$1" != -0 ] || command kill "$@"; }
sync() { :; }
umount() { :; }
sleep() { /bin/sleep 0.02; }
ELASTOS_BROWSER_VM_CONTROL_BRIDGE_PORT=19092 ELASTOS_BROWSER_VM_START_TELLS=1
echo pages >"$T/run/elastos/browser-start-failed"
${end}
end_failed_start >/dev/null 2>&1`, {
    files: {
      "opt/elastos/bin/node": late(`"${process.execPath}"`),
      "bin/python3": late(`"${python}"`),
      "opt/elastos/bin/browser-vm-guest-control-bridge": `#!/bin/sh
[ -S "$T/run/elastos/browser-start-failed.sock" ] && echo ready >>"$T/did" || echo missing >>"$T/did"
`,
    },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.did, "ready");
});

test("the start script reads the same bound", () => {
  assert.match(start, /^\. \/run\/elastos\/browser-start\.sh$/m);
  assert.match(init, /^\. \/run\/elastos\/browser-start\.sh\nstart_bound$/m);
  for (const text of [init, start, initrd]) assert.doesNotMatch(text, /for _ in \$\(seq 1 \d+\)/);
});
