#!/usr/bin/env python3
"""Install the two real Runtimes of one Linux release with the real installer, on this computer.

The programs are the ones a release would publish. The publisher is a fixture with a disposable key, served over HTTPS
on this machine only. Nothing outside a new folder below --work is changed, and that folder is removed at the end.

  linux-runtimes-install-journey.py --static elastos-PLATFORM --glibc elastos-PLATFORM-glibc

It proves which program a system like this one gets, that --static gives the other one, that the installer changes back,
that the data stays, and that a second program which does not start here gives way to the static one.
"""
import argparse
import hashlib
import http.server
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import ssl
import subprocess
import sys
import tempfile
import threading

SCRIPTS = Path(__file__).resolve().parent


def script(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


bootstrap, signer = script("install-bootstrap-test"), script("release-signer")
gate = script("verify-glibc-runtime")
PLATFORM = {"x86_64": "x86_64-linux", "aarch64": "aarch64-linux"}.get(platform.machine())


def fits_this_system(needed):
    """The rule of the installer, read here a second time: at least the glibc that the program asks for."""
    answer = subprocess.run(["getconf", "GNU_LIBC_VERSION"], capture_output=True, text=True)
    found = re.match(r"glibc (\d+)\.(\d+)", answer.stdout)
    return bool(found) and tuple(map(int, found.groups())) >= tuple(map(int, needed.split(".")))


def descriptor(data):
    return {"cid": signer.raw_cid(data), "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}


class Publisher:
    """One signed release with both programs, behind HTTPS on this machine."""

    def __init__(self, folder, version, static, glibc, needed):
        self.asked, name = [], PLATFORM
        components = json.dumps({"schema": "elastos.components/v1", "capsules": {}, "external": {}, "profiles": {}}).encode()
        release = bootstrap.sign_envelope({
            "schema": "elastos.release/v1", "version": version, "channel": "stable", "released_at": 1,
            "prev_release_cid": None, "capsule_records": [], "capsule_records_v2": [],
            "platforms": {name: {"binary": descriptor(static), "components": descriptor(components),
                                 "glibc": {"min_version": needed, "binary": descriptor(glibc)}}}}, "elastos.release.v1")
        self.did, release = release["signer_did"], bootstrap.encode_envelope(release)
        head = bootstrap.encode_envelope(bootstrap.sign_envelope({
            "schema": "elastos.release.head/v1", "version": version, "channel": "stable", "signer_did": self.did,
            "latest_release_cid": signer.raw_cid(release), "release_sha256": hashlib.sha256(release).hexdigest(),
            "updated_at": 1, "prev_head_cid": None}, "elastos.release.head.v1"))
        files = {"/release-head.json": head, "/release.json": release, f"/artifacts/elastos-{name}": static,
                 f"/artifacts/elastos-{name}-glibc": glibc}
        self.names = {f"/artifacts/elastos-{name}": "static", f"/artifacts/elastos-{name}-glibc": "glibc"}
        publisher = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                publisher.asked.append(self.path)
                data = files.get(self.path)
                self.send_response(200 if data is not None else 404)
                self.send_header("Content-Length", str(len(data or b"")))
                self.end_headers()
                self.wfile.write(data or b"")

            def log_message(self, *_):
                pass

        self.certificate = folder / "publisher.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
                        "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
                        "-keyout", str(folder / "publisher.key"), "-out", str(self.certificate)],
                       check=True, capture_output=True)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(self.certificate, folder / "publisher.key")
        self.server.socket = tls.wrap_socket(self.server.socket, server_side=True)
        self.url = f"https://localhost:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


class Computer:
    """A person's account: an own home folder in which the installer runs as they would run it."""

    def __init__(self, folder):
        self.folder = folder
        self.home = folder / "home"
        self.home.mkdir(mode=0o700)
        self.program = self.home / ".local/bin/elastos"
        self.data = self.home / ".local/share/elastos"

    def install(self, publisher, *options):
        env = {"HOME": str(self.home), "PATH": os.environ["PATH"], "LANG": "C.UTF-8", "SHELL": "/bin/bash",
               "CURL_CA_BUNDLE": str(publisher.certificate), "PYTHONDONTWRITEBYTECODE": "1"}
        publisher.asked.clear()
        done = subprocess.run(["bash", "-s", "--", "--install-only", "--publisher-gateway", publisher.url,
                               "--maintainer-did", publisher.did, *options], input=(SCRIPTS / "install.sh").read_text(),
                              env=env, cwd=self.folder, capture_output=True, text=True, timeout=600)
        assert done.returncode == 0, f"the installer failed:\n{done.stdout}\n{done.stderr}"
        return [publisher.names[path] for path in publisher.asked if path in publisher.names], done.stdout + done.stderr

    def has(self, expected, version):
        assert self.program.read_bytes() == expected, "another program was installed"
        answer = subprocess.run([str(self.program), "--version"], capture_output=True, text=True, timeout=60,
                                env={"HOME": str(self.home), "PATH": os.environ["PATH"]})
        assert answer.stdout == f"elastos {version}\n", f"the installed program does not start: {answer}"


def journey(folder, static_path, glibc_path):
    static, glibc = static_path.read_bytes(), glibc_path.read_bytes()
    assert static != glibc, "the two programs are one file"
    answer = subprocess.run([str(static_path), "--version"], capture_output=True, text=True, timeout=60, check=True)
    version = answer.stdout.removeprefix("elastos ").strip()
    computer = Computer(folder)
    needed = gate.oldest_system(glibc, PLATFORM)
    fits = fits_this_system(needed)
    wanted, kind = (glibc, "glibc") if fits else (static, "static")

    publisher = Publisher(folder, version, static, glibc, needed)
    loaded, words = computer.install(publisher)
    assert loaded == [kind], f"a fresh installation loaded {loaded} instead of {kind}"
    assert ("cannot load connection modules" in words.lower()) == (not fits), words
    computer.has(wanted, version)
    marker = computer.data / "a-file-of-the-owner"
    marker.write_text("stays")
    loaded, _ = computer.install(publisher, "--static")
    assert loaded == ["static"], f"--static loaded {loaded}"
    computer.has(static, version)
    loaded, _ = computer.install(publisher)
    assert loaded == [kind], f"the installer does not change back: {loaded}"
    computer.has(wanted, version)

    if fits:
        broken = Publisher(folder, version, static, b"#!/nonexistent/ld-linux.so\n", needed)
        loaded, words = computer.install(broken)
        assert loaded == ["glibc", "static"] and "does not start on this system" in words, (loaded, words)
        computer.has(static, version)
    assert marker.read_text() == "stays"
    return version, kind, needed


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--static", type=Path, required=True)
    parser.add_argument("--glibc", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=Path.home(), help="a folder that no other user can write to")
    args = parser.parse_args()
    if platform.system() != "Linux":
        parser.exit(2, "only Linux has two Runtimes\n")
    # The installer refuses a home below a folder that everybody can write to, such as /tmp.
    with tempfile.TemporaryDirectory(prefix=".linux-runtimes-journey-", dir=args.work.resolve()) as folder:
        version, kind, needed = journey(Path(folder), args.static.resolve(), args.glibc.resolve())
    libc = subprocess.run(["getconf", "GNU_LIBC_VERSION"], capture_output=True, text=True).stdout.strip() or "no glibc"
    print(f"PASS: ElastOS {version} on {platform.machine()} with {libc}: a fresh installation gets the {kind} program, "
          f"--static gives the static one, and the installer changes back. The other program needs glibc {needed}")


if __name__ == "__main__":
    main()
