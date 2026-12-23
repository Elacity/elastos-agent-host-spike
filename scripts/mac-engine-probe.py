#!/usr/bin/env python3
"""Time the pinned AI engine on this Mac: graphics or processor, with and without the box.

usage: mac-engine-probe.py ENGINE_ARCHIVE MODEL_GGUF OUT_JSON

For one GitHub job only; it is not part of the product. Every start uses the
product's own engine arguments. The box is the rule text that engine_plan.rs
renders, written out here for one folder.
"""
import http.client, json, os, shutil, socket, subprocess, sys, tarfile, tempfile, time
from pathlib import Path

TOKENS, LIMIT = 128, 120
PROMPT = "Write a very long and detailed novel about a lighthouse keeper. Begin with chapter one and keep writing."
GPU, PROCESSOR = ["--gpu-layers", "99"], ["--gpu-layers", "0", "--device", "none"]


class Unix(http.client.HTTPConnection):
    def __init__(self, path, timeout):
        super().__init__("localhost", timeout=timeout)
        self.path = str(path)

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


def ask(path, method, route, body=None, timeout=5):
    link = Unix(path, timeout)
    try:
        link.request(method, route, json.dumps(body) if body else None, {"content-type": "application/json"})
        reply = link.getresponse()
        return reply.status, json.loads(reply.read() or b"null")
    finally:
        link.close()


def box(engine, weight, unix):
    folders = sorted({str(parent) for path in (engine, engine.parent, weight, unix) for parent in path.parents})
    return "\n".join([
        "(version 1)", "(deny default)", "(deny network*)",
        f'(allow process-exec (literal "{engine}"))',
        f'(allow file-read* (subpath "{engine.parent}"))',
        f'(allow file-read* (literal "{weight}"))',
        f'(allow file-read* file-write* (literal "{unix}"))',
        f'(allow network-bind (literal "{unix}"))',
        f'(allow network-inbound (literal "{unix}"))',
        r'(allow file-read* (regex "^/System/Library/Extensions/AGXMetal[A-Za-z0-9_]+\\.bundle(/.*)?$"))',
        '(allow file-read* (subpath "/System/Library/Extensions/AppleParavirtGPUMetalIOGPUFamily.bundle"))',
        '(allow iokit-open-user-client (iokit-user-client-class "AGXDeviceUserClient") '
        '(iokit-user-client-class "IOSurfaceRootUserClient") (iokit-user-client-class "IOGPUDeviceUserClient"))',
        '(allow mach-lookup (global-name "com.apple.MTLCompilerService"))',
        '(allow file-read* (subpath "/usr/lib") (subpath "/System/Library"))',
        '(allow file-read-data (literal "/"))',
        '(allow file-read* file-write-data (literal "/dev/null"))',
        '(allow file-read* (literal "/dev/urandom"))',
        "(allow sysctl-read)",
        *(f'(allow file-read-metadata (literal "{folder}"))' for folder in folders)]) + "\n"


CACHE = Path(os.path.realpath(subprocess.check_output(["getconf", "DARWIN_USER_CACHE_DIR"], text=True).strip()))


class Folder:
    """One start's own graphics folder, with the three rules and the one entry of engine_plan.rs."""

    def __init__(self, kept=None):
        self.path = Path(tempfile.mkdtemp(prefix="elastos-engine-", dir=CACHE))
        self.code = self.path / "com.apple.metal"
        shutil.copytree(kept, self.code) if kept else self.code.mkdir(mode=0o700)
        self.entry = {"DIRHELPER_USER_DIR_SUFFIX": self.path.name}
        self.rules = "\n".join([
            '(allow mach-lookup (global-name "com.apple.system.opendirectoryd.membership"))',
            f'(allow file-read-metadata (literal "/var") (literal "{self.path}"))',
            f'(allow file-read* file-write-create file-write-data file-write-unlink (subpath "{self.code}"))']) + "\n"

    def files(self):
        return {str(f.relative_to(self.code)): f.stat().st_size for f in sorted(self.code.rglob("*")) if f.is_file()}


def make(engine, weight, work):
    """The boxed engine compiles its graphics code and ends: no model, no socket, no prompt."""
    folder, rules = Folder(), work / "make.sb"
    text = box(engine, weight, Path("/private/tmp/none/engine.sock"))
    closed = [line for line in text.splitlines() if str(weight) not in line and "engine.sock" not in line]
    rules.write_text("\n".join(closed) + "\n" + folder.rules)
    began = time.monotonic()
    ended = subprocess.run(["/usr/bin/sandbox-exec", "-f", str(rules), str(engine), "--list-devices"], env=folder.entry,
                           cwd="/", capture_output=True, timeout=LIMIT)
    return folder, {"name": "make", "seconds": round(time.monotonic() - began, 1), "status": ended.returncode,
                    "files": folder.files()}


def measure(engine, weight, work, name, device, boxed, kept=None):
    # A Unix socket path is short, so its folder lives directly in /private/tmp.
    folder = Path(tempfile.mkdtemp(prefix="probe-", dir="/private/tmp"))
    unix, log = folder / "engine.sock", work / f"{name}.log"
    threads = str(min(4, os.cpu_count() or 1))
    command = [str(engine), "-m", str(weight), "--host", str(unix), "--ctx-size", "4096", "--no-context-shift",
               "--parallel", "1", "--batch-size", "128", "--ubatch-size", "128", "--cache-ram", "0",
               "--threads", threads, "--threads-batch", threads, *device, "--alias", "probe"]
    if boxed:
        rules = work / f"{name}.sb"
        rules.write_text(box(engine, weight, unix) + (kept.rules if kept else ""))
        command = ["/usr/bin/sandbox-exec", "-f", str(rules), *command]
    row, began = {"name": name, "boxed": boxed, "device": device}, time.monotonic()
    with open(log, "wb") as output:
        child = subprocess.Popen(command, env=kept.entry if kept else {}, cwd="/", stdin=subprocess.DEVNULL, stdout=output, stderr=output)
        try:
            while "ready_seconds" not in row:
                if child.poll() is not None or time.monotonic() - began > LIMIT:
                    return {**row, "failed": f"not ready, exit status {child.poll()}"}
                try:
                    if ask(unix, "GET", "/health")[0] == 200:
                        row["ready_seconds"] = round(time.monotonic() - began, 1)
                except (OSError, http.client.HTTPException, ValueError):
                    pass
                time.sleep(.1)
            body = {"prompt": PROMPT, "n_predict": TOKENS, "ignore_eos": True, "cache_prompt": False}
            _, reply = ask(unix, "POST", "/completion", body, 300)
            timings = reply["timings"]
            row["tokens"], row["tokens_per_second"] = timings["predicted_n"], round(timings["predicted_per_second"], 1)
            # What this start would need for the product's longest answer.
            row["seconds_for_1024_tokens"] = round(row["ready_seconds"] + timings["prompt_ms"] / 1000
                                                   + 1024 / timings["predicted_per_second"], 1)
            row["fits_120_seconds"] = row["seconds_for_1024_tokens"] < 120
        except (OSError, http.client.HTTPException, ValueError, KeyError) as error:
            row["failed"] = f"{type(error).__name__}: {error}"
        finally:
            child.kill()
            child.wait()
            words = ("GPU name", "GPU family", "simdgroup", "loaded in", "offloaded", "error")
            row["engine_said"] = [line.strip()[:200] for line in log.read_text(errors="replace").splitlines()
                                  if any(word in line for word in words)][:20]
    return row


def main():
    archive, model, out = Path(sys.argv[1]), Path(sys.argv[2]).resolve(), Path(sys.argv[3])
    work = Path(tempfile.mkdtemp(prefix="mac-engine-probe-")).resolve()
    with tarfile.open(archive) as bundle:
        bundle.extractall(work / "unpacked", filter="data")
    source = next((work / "unpacked").rglob("llama-server")).parent
    # The Runtime's private copy holds regular files only.
    shutil.copytree(source, work / "engine", symlinks=False)
    engine = work / "engine/llama-server"

    def system(name):
        return subprocess.run(["/usr/sbin/sysctl", "-n", name], capture_output=True, text=True).stdout.strip()
    record = {"machine": {name: system(name) for name in
                          ("kern.hv_vmm_present", "hw.ncpu", "hw.memsize", "machdep.cpu.brand_string", "kern.osproductversion")},
              "rows": []}
    def add(row):
        record["rows"].append(row)
        print(json.dumps(row), flush=True)
    add(measure(engine, model, work, "as-today", PROCESSOR, True))
    kept, made = make(engine, model, work)
    add(made)
    for turn in (1, 2):
        for name, device in (("kept-processor", PROCESSOR), ("kept-graphics", GPU)):
            add(measure(engine, model, work, f"{name}-{turn}", device, True, Folder(kept.code)))
    out.write_text(json.dumps(record, indent=2) + "\n")
    print(json.dumps(record["machine"]))
    warm = [row.get("ready_seconds", 999) for row in record["rows"] if row["name"].startswith("kept-processor")]
    return 0 if max(warm) < 3 else 1


if __name__ == "__main__":
    sys.exit(main())
