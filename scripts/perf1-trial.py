#!/usr/bin/env python3
"""Measure one isolated installed Home. See --help for the release pin format."""
import argparse
import collections
import concurrent.futures
import ctypes
import datetime
import errno
import hashlib
import http.client
import json
import os
import platform
import re
import shutil
import signal
import socket
import stat
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

if os.name == "posix":
    import fcntl

PORT = 8090
CATEGORIES = ("runtime_controller", "providers", "capsules", "caches", "other_state")
DELTA_BASIS = "post-use minus setup; includes Home startup"
POLL = 0.1
IDLE = 30
RESERVE = 2 * 1024**3
INSTALLER = "https://elastos.elacitylabs.com/install.sh"
FIXTURE = (Path(__file__).resolve().parents[1] /
           "elastos/tests/fixtures/components/asks-nothing/bundle")
PROVIDERS = (
    "did-provider", "object-provider", "webspace-provider", "ipfs-provider",
    "model-provider", "chain-provider", "net-provider", "browser-local-exit",
    "walletconnect-local-exit", "exit-provider", "browser-engine-adapter",
    "wallet-provider",
)
PROCESS_ROLES = (*PROVIDERS, "localhost-provider", "content-block-graph-provider", "media-provider",
                 "protected-content-decrypt-provider", "protected-content-protect-provider",
                 "custody-provider", "availability-provider", "kubo")
SKIP_CONTROL_PLANE = "control-plane lc_check, no native process"
SKIP_PLATFORM = "Browser platform gate"
SKIP_BROWSER_CONFIG = "Browser local Exit helper is not configured"
SKIP_WALLETCONNECT_CONFIG = "WalletConnect connector configuration missing"
SKIP_PROFILE = "not started by this profile"
SKIP_LAZY = "lazy: not running during sample"
START_FAILURE = "unresolved: runtime reported a start failure"
PROFILE_SKIPS = frozenset((SKIP_CONTROL_PLANE, SKIP_PLATFORM, SKIP_BROWSER_CONFIG,
                           SKIP_WALLETCONNECT_CONFIG, SKIP_PROFILE))
# Home starts these only when its owner turned paid content on. The trial's Home is new.
PAID_CONTENT = frozenset(("media-provider", "protected-content-protect-provider", "protected-content-decrypt-provider"))

Process = collections.namedtuple("Process", "parent group birth rss hwm name")


class Failure(Exception):
    """A receipt-safe reason. Do not put child output or secrets in errors."""


def require(condition, reason):
    if not condition:
        raise Failure(reason)


def digest(path):
    with path.open("rb") as stream:
        h = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
        return h.hexdigest()


def obj(raw):
    value = json.loads(raw)
    if not isinstance(value, dict):
        raise ValueError("expected an object")
    return value


def check_stage(result, cid, signer):
    if result.returncode:
        if re.search(rb"\bbundle_(signature_not_accepted|trust_set_empty)\b", result.stderr):
            raise Failure("untrusted_signer")
        raise Failure("fixture_stage_failed")
    try:
        receipt = obj(result.stdout)
        require(receipt.get("cid") == cid and receipt.get("signer_did") == signer,
                "staged_identity_mismatch")
    except ValueError:
        raise Failure("staged_identity_mismatch") from None


def check_app(code, raw, cid, signer):
    try:
        result = obj(raw)
        require(code == 0 and all(result.get(k) == v for k, v in
                dict(cid=cid, signer_did=signer, name="asks-nothing", ended="ok").items()),
                "failed_app_result")
    except ValueError:
        raise Failure("failed_app_result") from None


def lock_file(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        require(stat.S_ISREG(os.fstat(fd).st_mode), "invalid_lock_file")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    finally:
        os.close(fd)


def host_locked(data):
    try:
        lock_file(data / "host-process.lock")
    except FileNotFoundError:
        return False
    except BlockingIOError:
        return True
    return False


def require_free_port(port=PORT):
    # Hold both binds through the check. The host needs the port when spawned,
    # so the exclusive lab and harness lease protect the handoff.
    sockets = []
    try:
        for family, address in ((socket.AF_INET, "127.0.0.1"), (socket.AF_INET6, "::1")):
            try:
                # Darwin can allow a specific bind beside a wildcard listener.
                with socket.socket(family) as probe_socket:
                    probe_socket.settimeout(0.25)
                    if probe_socket.connect_ex((address, port)) == 0:
                        raise Failure("listening_impostor")
                sock = socket.socket(family)
                sockets.append(sock)
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                if family == socket.AF_INET6:
                    sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
                sock.bind((address, port))
                sock.listen(1)
            except OSError as exc:
                if family == socket.AF_INET6 and exc.errno in (
                        errno.EAFNOSUPPORT, errno.EADDRNOTAVAIL, errno.EPROTONOSUPPORT):
                    continue
                if exc.errno == errno.EADDRINUSE:
                    raise Failure("listening_impostor") from None
                raise Failure("port_probe_unavailable") from None
    finally:
        for sock in sockets:
            sock.close()


def port_busy():
    try:
        require_free_port()
    except Failure as exc:
        if str(exc) == "listening_impostor":
            return True
        raise
    return False


class Census:
    def __init__(self, trial_env=()):
        self.trial_env = frozenset(trial_env)
        self.tagged = set()
        self.linux = sys.platform == "linux"
        if self.linux:
            self.boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
        else:
            self.libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)

    def linux_stat(self, pid):
        value = Path(f"/proc/{pid}/stat").read_text(errors="replace")
        _, _, fields = value.rpartition(")")
        return fields.split()

    def birth(self, pid):
        if self.linux:
            try:
                return f"linux:{self.boot}:{self.linux_stat(pid)[19]}"
            except (FileNotFoundError, ProcessLookupError):
                return None
        # proc_bsdinfo: four identity words, eight more u32 words, two
        # fixed command buffers, six u32 words, then the two u64 birth fields.
        buf = ctypes.create_string_buffer(136)
        n = self.libproc.proc_pidinfo(pid, 3, ctypes.c_uint64(0), buf, len(buf))
        if n != len(buf) or struct.unpack_from("=I", buf, 12)[0] != pid:
            return None
        sec, usec = struct.unpack_from("=QQ", buf, 120)
        return f"macos:{sec}:{usec}"

    def snapshot(self):
        rows = {}
        if not self.linux:
            raw = subprocess.check_output(
                ["/bin/ps", "-ww", "-axo", "pid=,ppid=,pgid=,rss=,state=,comm="],
                timeout=2, stderr=subprocess.DEVNULL, text=True, errors="replace")
            for line in raw.splitlines():
                fields = line.split(None, 5)
                if len(fields) < 6 or fields[4].startswith("Z"):
                    continue
                pid, parent, group, rss, _, name = fields
                birth = self.birth(int(pid))
                if birth:
                    rows[int(pid)] = Process(int(parent), int(group), birth,
                                             int(rss) * 1024, None, name)
            return rows
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            pid = int(entry.name)
            try:
                if entry.stat().st_uid != os.getuid():
                    continue
                fields = self.linux_stat(pid)
                if fields[0] == "Z":
                    continue
                status = (entry / "status").read_text(errors="replace")
                memory = dict(re.findall(r"^(VmRSS|VmHWM):\s+(\d+) kB$", status, re.M))
                try:
                    name = os.readlink(entry / "exe").removesuffix(" (deleted)")
                except OSError:
                    name = ""
                birth = f"linux:{self.boot}:{fields[19]}"
                if self.trial_env:
                    # Linux can still recognize a descendant that changed
                    # both ancestry and group before the first poll.
                    try:
                        environ = (entry / "environ").read_bytes().split(b"\0")
                        if not self.trial_env.isdisjoint(environ):
                            self.tagged.add((pid, birth))
                    except PermissionError:
                        pass
                if self.birth(pid) != birth:
                    continue
                rows[pid] = Process(int(fields[1]), int(fields[2]), birth,
                                    int(memory["VmRSS"]) * 1024 if "VmRSS" in memory else
                                    int(fields[21]) * os.sysconf("SC_PAGE_SIZE"),
                                    int(memory["VmHWM"]) * 1024 if "VmHWM" in memory else None,
                                    name)
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                continue
        return rows


class Processes:
    def __init__(self):
        self.roots = {}
        self.known = set()
        self.series = {}
        self.sums = []

    def observe(self, rows, tagged=()):
        self.known.update(tagged)
        owned = {pid: p for pid, p in rows.items()
                 if self.roots.get(pid) == p.birth or (pid, p.birth) in self.known}
        # An observed live member anchors its group. Do not trust bare,
        # historical group numbers after their last known member exits.
        while True:
            groups = {p.group for p in owned.values()}
            added = {pid: p for pid, p in rows.items() if pid not in owned and
                     (p.parent in owned or p.group in groups)}
            if not added:
                break
            owned.update(added)
        self.known.update((pid, p.birth) for pid, p in owned.items())
        return owned

    def sample(self, rows, elapsed, phase, tagged=()):
        owned = self.observe(rows, tagged)
        self.sums.append([elapsed, phase, sum(p.rss for p in owned.values())])
        for pid, p in owned.items():
            series = self.series.setdefault((pid, p.birth), {
                "pid": pid, "start_identity": p.birth, "names": [], "phase": phase, "_executable": p.name,
                "samples": [], "group": p.group,
            })
            name = Path(p.name).name
            if name and name not in series["names"]:
                series["names"].append(name)
            if p.name:
                series["_executable"] = p.name
            series["samples"].append([elapsed, phase, p.rss, p.hwm])
        return owned

    def report(self):
        for series in self.series.values():
            samples = series["samples"]
            idle = [s[2] for s in samples if s[1] == "idle"]
            series.update(peak_rss=max(s[2] for s in samples),
                          hwm=max((s[3] for s in samples if s[3] is not None), default=None),
                          idle_median_rss=statistics.median(idle) if idle else None)
        idle_sums = [s[2] for s in self.sums if s[1] == "idle"]
        return {"processes": list(self.series.values()), "simultaneous_series": self.sums,
                "peak_simultaneous_rss": max((s[2] for s in self.sums), default=None),
                "idle_median_simultaneous_rss": statistics.median(idle_sums) if idle_sums else None}


def check_stopped(survivors, locked, listening):
    require(not survivors, "leaked_child")
    require(not locked, "live_host_lock")
    require(not listening, "listener_after_teardown")


def stop(process, born, census, tracker, data):
    if process:
        if process.returncode is None and born and census.birth(process.pid) == born:
            try:
                os.kill(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        deadline = time.monotonic() + 15
        while process.poll() is None and time.monotonic() < deadline:
            tracker.observe(census.snapshot(), census.tagged)
            time.sleep(POLL)
        require(process.poll() is not None, "controller_stop_timeout")
        require(process.returncode == 0, "controller_stop_failed")
    survivors = tracker.observe(census.snapshot(), census.tagged)
    for filename in ("gateway-runtime-coords.json", "runtime-coords.json"):
        try:
            coords = obj((data / filename).read_bytes())
        except FileNotFoundError:
            continue
        pid = coords.get("pid")
        if pid in survivors and coords.get("process_start") == survivors[pid].birth:
            raise Failure("leaked_child")
        if (isinstance(pid, int) and pid > 0 and coords.get("process_start") and
                census.birth(pid) == coords["process_start"]):
            raise Failure("live_coordinates")
    check_stopped(survivors, host_locked(data), port_busy())


def scrub_survivors(census, tracker, processes):
    # Never signal a group or a PID based only on a log, path or parent PID.
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pid, p in tracker.observe(census.snapshot(), census.tagged).items():
            if census.birth(pid) == p.birth:
                try:
                    os.kill(pid, sig)
                except ProcessLookupError:
                    pass
        until = time.monotonic() + 2
        while time.monotonic() < until:
            for process in processes:
                process.poll()
            if not tracker.observe(census.snapshot(), census.tagged) and all(p.returncode is not None for p in processes):
                return True
            time.sleep(POLL)
    return False


def request(host, port, path, limit, payload=None):
    client = http.client.HTTPConnection(host, port, timeout=0.25)
    timer = None
    try:
        client.connect()
        sock = client.sock

        def expire():
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

        # A peer that drips response headers must not block the probe thread.
        timer = threading.Timer(0.55, expire)
        timer.daemon = True
        timer.start()
        client.request("GET" if payload is None else "POST", path,
                       body=payload, headers={"Content-Type": "application/json"} if payload else {})
        response = client.getresponse()
        require(response.status == 200, "delivery_http_status")
        # Bound total read time as well as socket inactivity.
        deadline = time.monotonic() + 0.3
        data = bytearray()
        while len(data) <= limit and time.monotonic() < deadline:
            chunk = response.read1(min(65536, limit + 1 - len(data)))
            if not chunk:
                return data
            data.extend(chunk)
        raise Failure("delivery_response_limit")
    finally:
        if timer:
            timer.cancel()
        client.close()


def controller_ready(data, pid, birth, version):
    # The controller publishes this status after its own readiness proof.
    try:
        status = obj((data / "update-controller/status.json").read_bytes())
    except (FileNotFoundError, ValueError):
        return None
    host = status.get("host_pid")
    generation = status.get("generation")
    if (status.get("phase") == "ready" and status.get("current_version") == version and
            status.get("controller_pid") == pid and status.get("controller_start") == birth and
            type(host) is int and host > 0 and isinstance(generation, str) and generation):
        return host, generation
    return None


def probe(data, owned, pin, page, asset, asset_name):
    coords = obj((data / "gateway-runtime-coords.json").read_bytes())
    metadata = obj((data / "host-process.lock").read_bytes())
    pid = coords.get("pid")
    require(pid in owned and coords.get("process_start") == owned[pid].birth and
            coords.get("runtime_kind") == "gateway" and
            coords.get("binary_sha256") == pin["binary_sha256"] and
            bool(coords.get("generation")) and bool(coords.get("attach_secret")) and
            metadata.get("pid") == pid and metadata.get("generation") == coords["generation"] and
            metadata.get("role") == "gateway" and host_locked(data), "foreign_coordinates")
    for host in ("127.0.0.1", "::1", "localhost"):
        addr = f"[{host}]" if host == "::1" else host
        base = f"http://{addr}:{PORT}"
        if coords.get("home_url") == base + "/home/":
            # localhost is a label in the receipt. Connect to literal
            # loopbacks so neither proxies nor resolver changes can redirect.
            hosts = ("127.0.0.1", "::1") if host == "localhost" else (host,)
            break
    else:
        raise Failure("foreign_coordinates")
    api_url = coords.get("api_url")
    require(isinstance(api_url, str), "foreign_coordinates")
    api = re.fullmatch(r"http://(127\.0\.0\.1|\[::1\]):([0-9]{1,5})/?", api_url)
    require(api and 1 <= int(api[2]) <= 65535, "foreign_coordinates")
    api_host, api_port = api[1].strip("[]"), int(api[2])
    health = obj(request(api_host, api_port, "/api/health", 4096))
    require(health.get("version") == pin["version"], "delivery_version_mismatch")
    attached = obj(request(api_host, api_port, "/api/auth/attach", 16384,
                           json.dumps({"secret": coords["attach_secret"], "scope": "client"})))
    require(bool(attached.get("token")), "delivery_attach_failed")
    for host in hosts:
        try:
            page_bytes = request(host, PORT, "/home/", 2 * 1024**2)
        except ConnectionRefusedError:
            continue
        require(hashlib.sha256(page_bytes).hexdigest() == page and
                hashlib.sha256(request(host, PORT, "/home/" + asset_name, 2 * 1024**2)).hexdigest() == asset,
                "delivery_bytes_mismatch")
        require(obj((data / "gateway-runtime-coords.json").read_bytes()) == coords,
                "coordinates_changed")
        return pid, coords["generation"]
    raise Failure("delivery_listener_unavailable")


def disk_category(relative):
    parts = relative.parts
    if parts[0] == "cache" or any("cache" in part.lower() for part in parts[:-1]):
        return "caches"
    if "update-controller" in parts or parts[:2] == ("home", "bin"):
        return "runtime_controller"
    if "bin" in parts:
        return "providers"
    if "capsules" in parts:
        return "capsules"
    return "other_state"


def filesystem_type(root):
    if sys.platform == "linux":
        return subprocess.check_output(
            ["/usr/bin/stat", "-f", "-c", "%T", str(root)], timeout=2, text=True).strip()
    device = subprocess.check_output(
        ["/bin/df", "-kP", str(root)], timeout=2, text=True).splitlines()[-1].split()[0]
    lines = subprocess.check_output(["/sbin/mount"], timeout=2, text=True).splitlines()
    for line in lines:
        if line.startswith(device + " on "):
            return line.rsplit(" (", 1)[-1].split(",")[0].rstrip(")")
    raise Failure("filesystem_type_unavailable")


def disk_usage(root):
    totals = {name: {"allocated": 0, "logical": 0} for name in CATEGORIES}
    seen = set()
    for path in sorted(root.rglob("*")):
        try:
            st = path.lstat()
        except FileNotFoundError:
            continue
        key = st.st_dev, st.st_ino
        if key not in seen:
            seen.add(key)
            row = totals[disk_category(path.relative_to(root))]
            row["allocated"] += st.st_blocks * 512
            row["logical"] += st.st_size
    return totals


def tree_hash(root):
    # PERF-1 tree digest v1. Canonical JSON lines of relative path, entry kind,
    # and file SHA-256 or symlink target. Never follow links when walking.
    require(root.is_dir() and not root.is_symlink(), "capsule_tree_missing")
    h = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        kind, value = ("link", os.readlink(path)) if path.is_symlink() else (
            ("dir", "") if path.is_dir() else ("file", digest(path)))
        h.update(json.dumps([path.relative_to(root).as_posix(), kind, value],
                            separators=(",", ":")).encode() + b"\n")
    return h.hexdigest()


def mem_bytes():
    if sys.platform == "linux":
        match = re.search(r"^MemTotal:\s+(\d+) kB", Path("/proc/meminfo").read_text(), re.M)
        return int(match[1]) * 1024
    return int(subprocess.check_output(["/usr/sbin/sysctl", "-n", "hw.memsize"], timeout=2))


def private_env(root):
    variables = {"HOME": "home", "XDG_DATA_HOME": "data", "XDG_CACHE_HOME": "cache",
                 "XDG_CONFIG_HOME": "config", "XDG_STATE_HOME": "state",
                 "XDG_RUNTIME_DIR": "runtime", "TMPDIR": "tmp"}
    env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C",
           "ELASTOS_NO_MODIFY_PATH": "1"}
    for key, folder in variables.items():
        path = root / folder
        path.mkdir(mode=0o700)
        env[key] = str(path)
    return env


def load_pin(path):
    pin = obj(path.read_bytes())
    for name in ("installer_sha256", "release_sha256", "binary_sha256",
                 "components_sha256", "capsule_tree_sha256"):
        require(re.fullmatch(r"[0-9a-f]{64}", pin.get(name, "")), "invalid_release_pin")
    for name in ("source_commit", "source_tree"):
        require(re.fullmatch(r"[0-9a-f]{40}", pin.get(name, "")), "invalid_release_pin")
    require(isinstance(pin.get("space_bytes"), int) and pin["space_bytes"] > 0 and
            bool(pin.get("version")), "invalid_release_pin")
    return pin


def install(root, data, binary, pin, run, receipt):
    installer = root / "install.sh"
    with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(INSTALLER, timeout=15) as resp:
        installer.write_bytes(resp.read(1024 * 1024 + 1))
    require(digest(installer) == pin["installer_sha256"], "installer_pin_mismatch")
    run(["/bin/bash", installer, "--install-only", "--install-dir", binary.parent],
        "install_failed", timeout=1800)
    release_path = data / "installation/release.json"
    require(digest(release_path) == pin["release_sha256"] and
            digest(binary) == pin["binary_sha256"] and not binary.is_symlink(),
            "release_pin_mismatch")
    release = obj(release_path.read_bytes())["payload"]
    lane = ("aarch64" if platform.machine() in ("arm64", "aarch64") else "x86_64")
    lane += "-darwin" if sys.platform == "darwin" else "-linux"
    require(release["version"] == pin["version"] and
            release["platforms"][lane]["binary"]["sha256"].removeprefix("sha256:") ==
            pin["binary_sha256"], "release_platform_mismatch")
    receipt["installed"] = {k: pin[k] for k in ("source_commit", "source_tree", "version",
                                                "binary_sha256", "release_sha256")}
    receipt["installed"]["time_utc"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
    receipt["installed"]["release_platform"] = lane
    receipt["installed"]["head_sha256"] = digest(data / "installation/release-head.json")
    receipt["installed"]["source_binding"] = "operator release pin keyed by verified release SHA-256"
    run([binary, "setup", "--isolated"], "setup_failed", timeout=1800)
    require((data / "collaboration-isolated-v1").read_bytes() == b"isolated\n",
            "isolation_marker_missing")
    manifest = data / "components.json"
    require(digest(binary) == pin["binary_sha256"] and
            digest(manifest) == pin["components_sha256"] and
            tree_hash(data / "capsules") == pin["capsule_tree_sha256"], "setup_provenance_mismatch")
    receipt["installed"].update(components_sha256=pin["components_sha256"],
                                capsule_tree_sha256=pin["capsule_tree_sha256"],
                                components_manifest=obj(manifest.read_bytes()))


def stage(root, data, binary, run, untrusted):
    folder = root / "fixture"
    shutil.copytree(FIXTURE, folder)
    cid = obj(run([binary, "stage-bundle", folder], "fixture_cid_failed").stdout)["cid"]
    keys = root / "keys"
    keys.mkdir(mode=0o700)
    config = data / "config.toml"
    require(not config.is_symlink(), "fixture_config_symlink")
    original = config.read_bytes() if config.exists() else None
    try:
        run([binary, "keys", "generate", "--output", keys], "fixture_key_failed")
        signed = obj(run([binary, "sign-payload", "--domain", "elastos.capsule.bundle.v1",
                          "--key", keys / "private.key"], "fixture_signing_failed",
                         input_bytes=cid.encode("ascii")).stdout)
        sigfile = root / "fixture.sig.json"
        sigfile.write_text(json.dumps({**signed, "schema": "elastos.capsule.bundle-signature/v1",
                                       "cid": cid}))
        public = (keys / "public.key").read_text().strip()
        require(re.fullmatch(r"[0-9a-f]{64}", public), "invalid_fixture_public_key")
    finally:
        shutil.rmtree(keys)
    if not untrusted:
        # A fresh Home should have no local trusted_keys override. Fail rather
        # than risk altering a table or broadening an existing trust setting.
        require(not re.search(rb'^\s*["\']?trusted_keys["\']?\s*=', original or b"", re.M),
                "fixture_trust_already_configured")
        config.write_bytes(f'trusted_keys = ["{public}"]\n'.encode() + (original or b""))
    try:
        result = run([binary, "stage-bundle", folder, "--signature", sigfile],
                     None)
        check_stage(result, cid, signed["signer_did"])
        require(not untrusted, "unexpected_untrusted_admission")
    except BaseException:
        restore_config(config, original)
        raise
    return cid, signed["signer_did"], (config, original)


def restore_config(path, original):
    if original is None:
        path.unlink(missing_ok=True)
    else:
        path.write_bytes(original)


def attribute_executables(tracker, guard, data, root, manifest, arch):
    """Attribute checked copies by signed hash, outside timed windows."""
    os_name = "darwin" if sys.platform == "darwin" else "linux"
    cpu = "arm64" if arch in ("arm64", "aarch64") else "amd64"
    lane = f"{os_name}-{cpu}"
    components = collections.defaultdict(list)
    for name, component in manifest.get("external", {}).items():
        info = component.get("platforms", {}).get(lane, {})
        checksum = info.get("checksum", component.get("checksum", ""))
        if checksum and checksum.startswith("sha256:"):
            components[checksum[7:]].append(name)
    with guard:
        observed = list(tracker.series.values())
    for series in observed:
        path = Path(series["_executable"])
        if path.name != "provider":
            continue
        try:
            resolved = path.resolve(strict=True)
            if root in resolved.parents:
                series["component_candidates"] = components[digest(resolved)]
        except (FileNotFoundError, PermissionError):
            continue


def home_profile(manifest):
    return manifest.get("profiles", {}).get("home", {}).get("components", [])


def profile_process_roles(manifest):
    external = manifest.get("external", {})
    return {role for role in home_profile(manifest)
            if role in PROCESS_ROLES or external.get(role, {}).get("provider_runtime")}


def provider_skip(role, home, arch, browser_config, walletconnect_config):
    """Exclusions for the isolated Home profile, not inferred from absence."""
    if role == "localhost-provider":
        return "not_started_by_profile", SKIP_CONTROL_PLANE
    if role in ("browser-engine-adapter", "browser-local-exit") and arch not in ("arm64", "aarch64"):
        return "not_started_by_profile", SKIP_PLATFORM
    if role == "browser-local-exit" and not browser_config:
        return "not_started_by_profile", SKIP_BROWSER_CONFIG
    if role == "walletconnect-local-exit" and not walletconnect_config:
        return "not_started_by_profile", SKIP_WALLETCONNECT_CONFIG
    if role in PAID_CONTENT or (role not in home and role not in PROVIDERS):
        return "not_started_by_profile", SKIP_PROFILE
    if role == "kubo":
        # The isolated profile starts Kubo on demand.
        return "lazy_not_running", SKIP_LAZY
    return None


def startup_log_section(data, generation):
    """Return only fixed marker names from the selected controller log section."""
    if not generation:
        return None
    limit = 8 * 1024**2
    try:
        with (data / "update-controller/runtime.log").open("rb") as stream:
            stream.seek(max(0, os.fstat(stream.fileno()).st_size - limit))
            raw = stream.read(limit).decode(errors="replace")
    except FileNotFoundError:
        return None
    sections = re.split(r"^=== [^\n]*?; generation ([^\n]+?); unix time \d+ ===\r?$",
                        raw, flags=re.M)
    for logged_generation, body in zip(sections[1::2], sections[2::2]):
        if logged_generation == generation:
            break
    else:
        return None

    fixed = (
        ("[gateway] ElastOS", "gateway_started"),
        ("collaboration startup: starting Carrier", "carrier_starting_in_host"),
        ("Carrier node online", "carrier_online_in_host"),
    )
    roles = "|".join(map(re.escape, PROCESS_ROLES))
    provider = re.compile(
        rf"\b(?:(Skipping|Failed to spawn) ({roles})\b|"
        rf"({roles}) (helper|(?:v2 )?capsule) from )")
    markers = []
    for line in body.splitlines():
        for phrase, event in fixed:
            if phrase in line:
                markers.append({"event": event})
                break
        else:
            match = provider.search(line)
            if match:
                action, failure_role, start_role, kind = match.groups()
                event = ("provider_skipped" if action == "Skipping" else
                         "provider_spawn_failed" if action else
                         "local_exit_started" if kind == "helper" else "provider_started")
                markers.append({"event": event, "role": failure_role or start_role})
    return {"generation": generation, "markers": markers}


def startup_evidence(data, report, manifest, arch, idle_end, census_s, *, generation=None):
    """A spawn sample alone is not evidence that a provider started."""
    home = home_profile(manifest)
    roles = set(PROCESS_ROLES) | profile_process_roles(manifest)
    browser_config = (data / "config/browser-local-exit.json").exists()
    walletconnect_config = any((data / p).exists() for p in (
        "ElastOS/SystemServices/WalletConnect/config.json", "capsules/wallet-walletconnect/vendor/connector.json"))
    exits = {"browser-local-exit", "walletconnect-local-exit"}
    enabled_exits = {r for r in exits if not provider_skip(r, home, arch, browser_config, walletconnect_config)}
    seen = collections.defaultdict(list)
    ambiguous = set()
    helpers = []
    for series in report["processes"]:
        names = {n.removesuffix(" (deleted)") for n in series["names"]}
        candidates = roles & (names | set(series.get("component_candidates", [])))
        # The two relay roles run the same signed binary. A single enabled
        # role is attributable. Start order alone cannot distinguish two.
        if "browser-local-exit" in candidates:
            helpers.append(series["pid"])
            candidates = (candidates - {"browser-local-exit"}) | (enabled_exits or exits)
        if len(candidates) == 1:
            seen[next(iter(candidates))].append(series)
        else:
            ambiguous.update(candidates)
    results = {}
    for role in sorted(roles):
        series = seen[role]
        live = [p for p in series if (p["pid"], p["start_identity"]) in idle_end
                and any(sample[:2] == [census_s, "idle"] for sample in p["samples"])]
        exclusion = provider_skip(role, home, arch, browser_config, walletconnect_config)
        if role in ambiguous:
            result = dict(state="failed", reason="ambiguous_process_identity")
        elif series and len(live) != len(series):
            result = dict(state="failed", reason="process_exited_before_idle_end")
        elif live:
            result = dict(state="started", processes=[
                dict(pid=p["pid"], start_identity=p["start_identity"],
                     sample=next(s for s in reversed(p["samples"]) if s[:2] == [census_s, "idle"]))
                for p in live])
        elif exclusion:
            result = dict(state=exclusion[0], reason=exclusion[1])
        else:
            result = dict(state="failed", reason="no_confirmed_process_at_idle_end")
        results[role] = result
    log_section = startup_log_section(data, generation)
    markers = log_section["markers"] if log_section is not None else []
    events = {marker["event"] for marker in markers}
    return {"default_profile": home, "startup_order": list(PROVIDERS),
            "browser_platform_available": arch in ("arm64", "aarch64"),
            "browser_local_exit_config_present": browser_config,
            "walletconnect_connector_config_present": walletconnect_config,
            "walletconnect_sdk_present": (data / "capsules/wallet-walletconnect/vendor/reown-appkit.js").is_file(),
            "provider_results": results, "provider_census_s": census_s,
            "log_section": log_section,
            "gateway_started": "gateway_started" in events,
            "carrier_starting_in_host": "carrier_starting_in_host" in events,
            "carrier_online_in_host": "carrier_online_in_host" in events,
            "local_exit_log_order": [m["role"] for m in markers if m["event"] == "local_exit_started"],
            # Compatibility diagnostics for existing receipt readers. The
            # baseline uses only provider_results for its coverage decision.
            "pids_by_role": {r: [p["pid"] for p in rows] for r, rows in seen.items() if rows},
            "skip_or_missing": {r: START_FAILURE if v["state"] == "failed" else v["reason"]
                                for r, v in results.items() if v["state"] != "started"},
            "unattributed_local_exit_pids": helpers if exits & ambiguous else []}


def require_install_parent(root):
    require(os.fspath(root) not in ("/tmp", "/private/tmp") and
            not any(p in root.parents for p in (Path("/tmp"), Path("/private/tmp"),
                                                Path(tempfile.gettempdir()).resolve())) and
            "target" not in root.parts, "disposable_install_parent")


def measure(args, root, pin, receipt):
    require_install_parent(root)
    env = private_env(root)
    data = (Path(env["HOME"]) / "Library/Application Support/elastos" if sys.platform == "darwin"
            else Path(env["XDG_DATA_HOME"]) / "elastos")
    binary = Path(env["HOME"]) / "bin/elastos"
    # The controller forwards these private paths when it clears the environment.
    census = Census(os.fsencode(f"{key}={env[key]}") for key in ("HOME", "XDG_DATA_HOME"))
    tracker = Processes()
    processes = []
    guard = threading.Lock()
    finish = threading.Event()
    background_error = []
    owned = {}
    phase = "prepare"
    started = None
    controller = born = trust = generation = host_pid = host_birth = None
    delivery_time = None
    previous = None
    idle_end_processes = set()
    provider_census_s = None

    def sample():
        nonlocal owned
        while not finish.is_set():
            tick = time.monotonic()
            try:
                with guard:
                    rows = census.snapshot()
                    owned = (tracker.observe(rows, census.tagged) if started is None or phase == "cleanup" else
                             tracker.sample(rows, round(time.monotonic() - started, 6), phase, census.tagged))
            except (OSError, ValueError, TypeError, subprocess.SubprocessError):
                background_error.append("process_census_unavailable")
                return
            finish.wait(max(0, POLL - (time.monotonic() - tick)))

    def spawn(command, stdout, stderr, stdin, label=None):
        nonlocal started
        cmd = [os.fspath(v) for v in command]
        receipt["commands"].append([s.replace(str(root), "$TRIAL") for s in cmd])
        with guard:
            if label == "home":
                started = time.monotonic()
            process = subprocess.Popen(cmd, cwd=root, env=env, start_new_session=True,
                                       stdin=stdin, stdout=stdout, stderr=stderr)
            processes.append(process)
            birth = census.birth(process.pid)
            if birth:
                tracker.roots[process.pid] = birth
        return process, birth

    def run(command, reason, timeout=120, input_bytes=None):
        # Use private files so a leaking child cannot keep communicate() open.
        with tempfile.TemporaryFile(dir=root) as output, tempfile.TemporaryFile(dir=root) as errors, \
                tempfile.TemporaryFile(dir=root) as inp:
            inp.write(input_bytes or b"")
            inp.seek(0)
            process, _ = spawn(command, output, errors, inp)
            try:
                code = process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                raise Failure("preparation_command_timeout") from None
            output.seek(0)
            errors.seek(0)
            result = subprocess.CompletedProcess([], code, output.read(1024**2), errors.read(1024**2))
            if reason:
                require(code == 0, reason)
            return result

    # Validate census access before installing or spawning any children.
    try:
        require(os.getpid() in census.snapshot(), "process_census_unavailable")
    except (OSError, ValueError, subprocess.SubprocessError):
        raise Failure("process_census_unavailable") from None
    free = shutil.disk_usage(root).free
    require(free >= pin["space_bytes"] + RESERVE, "insufficient_free_space")
    receipt["host"].update(ram_bytes=mem_bytes(), free_before_bytes=free,
                           filesystem=filesystem_type(root))
    thread = threading.Thread(target=sample, daemon=True)
    receipt["retain_root"] = True
    thread.start()
    try:
        install(root, data, binary, pin, run, receipt)
        require(shutil.disk_usage(root).free >= RESERVE, "insufficient_free_space")
        receipt["disk"]["setup"] = disk_usage(root)
        cid, signer, trust = stage(root, data, binary, run, args.untrusted_fixture)
        receipt["fixture"] = {"cid": cid, "signer_did": signer, "name": "asks-nothing"}
        receipt["disk"]["staging"] = disk_usage(root)
        require(shutil.disk_usage(root).free >= RESERVE, "insufficient_free_space")
        capsule = data / "capsules/home"
        manifest = obj((capsule / "capsule.json").read_bytes())
        page = (capsule / manifest["entrypoint"]).resolve()
        asset_name = "home-boot-hint.js"
        asset = (page.parent / asset_name).resolve()
        require((data / "capsules").resolve() in capsule.resolve().parents and
                capsule.resolve() in page.parents and capsule.resolve() in asset.parents and
                asset_name.encode() in page.read_bytes(), "required_home_asset_missing")
        page_sha, asset_sha = digest(page), digest(asset)
        receipt["delivery_expected"] = {"page_sha256": page_sha, "asset_sha256": asset_sha,
                                        "asset": asset_name}
        require(not (data / "gateway-runtime-coords.json").exists() and not host_locked(data),
                "stale_prepared_home")
        with guard:
            require(not tracker.observe(census.snapshot(), census.tagged), "preparation_leaked_child")
        require(not background_error, "process_census_unavailable")
        require_free_port()
        with (root / "controller.stdout").open("wb") as out, \
                (root / "controller.stderr").open("wb") as err, \
                concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
            phase = "startup"
            controller, born = spawn([binary, "home", "--browser", "--no-open"],
                                     out, err, subprocess.DEVNULL, "home")
            require(born, "controller_birth_unavailable")
            deadline = started + 130  # Operational timeout, not a PERF budget.
            future = last_marker = None
            last_probe = "fresh_coordinates_missing"
            while time.monotonic() < deadline:
                require(not background_error, "process_census_unavailable")
                marker = controller_ready(data, controller.pid, born, pin["version"])
                if marker != last_marker:
                    last_marker = marker
                    if marker is not None:
                        receipt["timing"]["controller_marker_s"] = time.monotonic() - started
                if future is not None and future.done():
                    try:
                        pid, generation, delivered = future.result()
                        if delivery_time is None:
                            delivery_time = delivered
                            receipt["timing"]["first_delivery_s"] = delivered
                        if marker == (pid, generation):
                            with guard:
                                ready = owned.get(pid)
                            coords = obj((data / "gateway-runtime-coords.json").read_bytes())
                            if ready and census.birth(pid) == ready.birth and (
                                    coords.get("process_start"), coords.get("generation")) == (
                                        ready.birth, generation):
                                require(controller.poll() is None, "controller_exited_before_ready")
                                host_birth = ready.birth
                                host_pid = pid
                                receipt["timing"]["home_ready_s"] = time.monotonic() - started
                                break
                    except (OSError, ValueError, http.client.HTTPException, Failure) as exc:
                        last_probe = str(exc) if isinstance(exc, Failure) else "delivery_probe_incomplete"
                    future = None
                if controller.poll() is not None:
                    raise Failure("controller_exited_before_ready")
                if future is None:
                    with guard:
                        snapshot = owned
                    if (data / "gateway-runtime-coords.json").is_file():
                        def timed_probe(snapshot=snapshot):
                            pid, gen = probe(data, snapshot, pin, page_sha, asset_sha, asset_name)
                            return pid, gen, time.monotonic() - started
                        future = executor.submit(timed_probe)
                time.sleep(POLL)
            else:
                receipt["last_delivery_check"] = last_probe
                raise Failure("home_ready_timeout")

        if args.mode == "app":
            phase = "app"
            with (root / "app.stdout").open("wb") as output, \
                    (root / "app.stderr").open("wb") as err:
                launched = time.monotonic()
                app, _ = spawn([binary, "run", "--bundle", cid], output, err, subprocess.DEVNULL)
                try:
                    app.wait(timeout=120)
                except subprocess.TimeoutExpired:
                    raise Failure("app_result_timeout") from None
                with (root / "app.stdout").open("rb") as stream:
                    check_app(app.returncode, stream.read(1024**2), cid, signer)
                ended = time.monotonic()
                receipt["timing"].update(app_launch_to_result_s=ended - launched,
                                         home_start_to_result_s=ended - started)
        phase = "idle"
        idle_end = time.monotonic() + IDLE
        while time.monotonic() < idle_end:
            require(not background_error, "process_census_unavailable")
            require(controller.poll() is None, "controller_exited_during_idle")
            time.sleep(min(POLL, max(0, idle_end - time.monotonic())))
        with guard:
            rows = census.snapshot()
            census_s = round(time.monotonic() - started, 6)
            final_rows = tracker.sample(rows, census_s, "idle", census.tagged)
            coords = obj((data / "gateway-runtime-coords.json").read_bytes())
            require(host_pid in final_rows and final_rows[host_pid].birth == host_birth and
                    (coords.get("pid"), coords.get("process_start"), coords.get("generation")) ==
                    (host_pid, host_birth, generation), "home_generation_changed_during_trial")
            idle_end_processes = {(pid, p.birth) for pid, p in final_rows.items()}
            provider_census_s = census_s
            phase = "post_use"
        attribute_executables(tracker, guard, data, root,
                              receipt["installed"]["components_manifest"], platform.machine())
        receipt["disk"]["use"] = disk_usage(root)
        if args.mode == "app":
            # This includes Home startup and idle growth. Slice 2 can
            # subtract the matched idle lane to isolate first app use.
            receipt["disk"]["app_delta_basis"] = DELTA_BASIS
            receipt["disk"]["app_delta_by_category"] = {
                name: {key: receipt["disk"]["use"][name][key] -
                       receipt["disk"]["setup"][name][key] for key in sizes}
                for name, sizes in receipt["disk"]["use"].items()
            }
            receipt["disk"]["post_stage_growth_by_category"] = {
                name: {key: receipt["disk"]["use"][name][key] -
                       receipt["disk"]["staging"][name][key] for key in sizes}
                for name, sizes in receipt["disk"]["use"].items()
            }
            receipt["disk"]["staging_delta_by_category"] = {
                name: {key: receipt["disk"]["staging"][name][key] -
                       receipt["disk"]["setup"][name][key] for key in sizes}
                for name, sizes in receipt["disk"]["staging"].items()
            }
    except BaseException as exc:
        previous = exc
        raise
    finally:
        phase = "cleanup"
        cleanup_signals = []

        def defer_interrupt(sig, _frame):
            cleanup_signals.append(sig)

        handlers = {sig: signal.signal(sig, defer_interrupt)
                    for sig in (signal.SIGINT, signal.SIGTERM)}
        finish.set()
        thread.join()
        try:
            stop(controller, born, census, tracker, data)
            require(all(p.poll() is not None for p in processes), "leaked_child")
            if background_error:
                raise Failure(background_error[0])
        except (OSError, ValueError, subprocess.SubprocessError, Failure) as exc:
            receipt["cleanup_failure"] = str(exc) if isinstance(exc, Failure) else "cleanup_inspection_failed"
            try:
                if (scrub_survivors(census, tracker, processes) and not background_error and
                        not host_locked(data) and not port_busy() and
                        receipt["cleanup_failure"] != "live_coordinates"):
                    receipt["retain_root"] = False
            except (OSError, ValueError, subprocess.SubprocessError, Failure):
                pass
            if previous is None:
                previous = Failure(receipt["cleanup_failure"])
        else:
            receipt["retain_root"] = False
        finally:
            if trust:
                try:
                    restore_config(*trust)
                except OSError:
                    receipt["retain_root"] = True
                    receipt["fixture_cleanup_failure"] = "fixture_trust_restore_failed"
                    if previous is None:
                        previous = Failure("fixture_trust_restore_failed")
            receipt["rss"] = tracker.report()
            for series in receipt["rss"]["processes"]:
                series.pop("_executable", None)
                identity = series["pid"], series["start_identity"]
                if identity == (host_pid, host_birth):
                    series["role"] = "home_host_including_carrier"
                if controller and identity == (controller.pid, born):
                    series["role"] = "home_controller"
            try:
                if provider_census_s is not None:
                    receipt["startup"] = startup_evidence(
                        data, receipt["rss"], receipt["installed"]["components_manifest"],
                        platform.machine(), idle_end_processes, provider_census_s,
                        generation=generation)
            finally:
                for sig, handler in handlers.items():
                    signal.signal(sig, handler)
        if previous is not None:
            raise previous
        require(not cleanup_signals, "interrupted")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""Pin JSON (one reviewed release and machine lane):
  version, source_commit, source_tree, installer_sha256, release_sha256,
  binary_sha256, components_sha256, capsule_tree_sha256, space_bytes.
Bind the source IDs to the exact signed release.json SHA-256 from the release
provenance. Pin the published installer, the binary for this platform and the
prepared isolated closure. See tree_hash() for the capsule digest format.
space_bytes is an estimate of peak install, setup, fixture and working space
for this lane, excluding the harness's separate 2 GiB reserve.
Use a stable test-only filesystem path. Run on an exclusive lab host or in
a private network environment because installed Home needs loopback port 8090.
--untrusted-fixture is an installed negative check and must fail staging.
""")
    parser.add_argument("--pin", required=True, type=Path)
    parser.add_argument("--parent", required=True, type=Path, help="existing private stable test directory")
    parser.add_argument("--receipt", required=True, type=Path, help="new JSON file outside the trial root")
    parser.add_argument("--mode", choices=("app", "idle"), default="app")
    parser.add_argument("--cache", choices=("uncontrolled", "warm", "reboot-first"), default="uncontrolled")
    parser.add_argument("--untrusted-fixture", action="store_true")
    args = parser.parse_args()

    def interrupted(_signum, _frame):
        # Let cleanup finish if a second signal arrives.
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        raise Failure("interrupted")

    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    os.umask(0o077)
    receipt = {"schema": "elastos.perf1.trial/v1", "status": "failed", "mode": args.mode,
               "cache": args.cache, "host": {"os": platform.system(), "release": platform.release(),
                                             "architecture": platform.machine(),
                                             "network_mode": "isolated Home in exclusive lab"},
               "commands": [], "disk": {}, "timing": {}}
    root = None
    lease = None
    try:
        destination = args.receipt.open("x")
    except OSError:
        print("receipt_unavailable", file=sys.stderr)
        return 1
    try:
        require(sys.platform in {"darwin", "linux"}, "unsupported_platform")
        overrides = {"ELASTOS_RUNTIME_BINARY", "ELASTOS_CAPSULE_BIN_DIR"}
        require(not any(k in overrides or (k.startswith("ELASTOS_") and k.endswith("_BIN"))
                        for k in os.environ), "elastos_binary_override")
        pin = load_pin(args.pin)
        parent = args.parent.resolve(strict=True)
        require(parent.is_dir() and parent.stat().st_uid == os.getuid() and
                (parent.stat().st_mode & 0o077) == 0, "parent_not_private")
        lease = os.open(parent / ".perf1-port-8090.lock",
                        os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
        try:
            require(stat.S_ISREG(os.fstat(lease).st_mode), "invalid_lease_file")
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Failure("trial_port_reserved") from None
        require_free_port()
        root = Path(tempfile.mkdtemp(prefix="perf1-", dir=parent))
        measure(args, root, pin, receipt)
        receipt["status"] = "passed"
    except Failure as exc:
        receipt["failure"] = str(exc)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as exc:
        # No paths, secrets, installer output or arbitrary HTTP bytes.
        receipt["failure"] = "trial_error_" + type(exc).__name__
    finally:
        if root:
            if receipt.pop("retain_root", False):
                print(f"Retained private trial root at {root}", file=sys.stderr)
                receipt["private_root_retained"] = True
            else:
                try:
                    shutil.rmtree(root)
                except OSError:
                    receipt.update(status="failed", failure="trial_root_cleanup_failed",
                                   private_root_retained=True)
                    print(f"Retained private trial root at {root}", file=sys.stderr)
        if lease is not None:
            os.close(lease)
        with destination:
            json.dump(receipt, destination, indent=2)
            destination.write("\n")
    if receipt["status"] != "passed":
        print(receipt["failure"], file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
