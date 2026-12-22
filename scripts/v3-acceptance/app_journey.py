#!/usr/bin/env python3
"""CC-1: a developer makes an app with the installed `elastos` only, and uses it in a preview.

create -> build -> sign -> preview -> press a button -> send text -> stop, then the apps a preview must refuse, and a
second round after a change. path-11 runs the same steps beside an installed Home, and also opens the preview in a real
browser. On its own, with nothing but one program:

  python3 scripts/v3-acceptance/app_journey.py path/to/elastos

It copies the program to an empty folder with its own HOME outside any checkout, and exits 1 unless all of it was tried and works.
--inner-record-may-be-missing accepts one untried case, an app whose built-in record was changed; it still says
INCOMPLETE, never PASS. Remove the option with #2403, which lets `capsule build` put a record inside an app.
The machine needs Rust with the wasm32-unknown-unknown target. Standard library only.
"""
import base64
import contextlib
import hashlib
import json
import os
import re
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

if not __debug__:
    raise SystemExit("Python runs without assertions here, so no test could fail; unset PYTHONOPTIMIZE")

LIMIT = 600  # seconds for the whole journey, and to wait for one real sign
SHOWN = "hello from the preview 🍎"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def one_line(text):
    return " ".join(re.sub(r"\x1b\[[0-9;]*m", "", str(text)).split())[:600]


class Program:
    """The installed `elastos`, run as a developer runs it."""

    def __init__(self, elastos, env, used=lambda what: None):
        self.elastos, self.env, self.used = str(elastos), env, used

    def command(self, project, *args, env=None, stdin=""):
        done = subprocess.run([self.elastos, *map(str, args)], cwd=project, env=dict(self.env, **(env or {})),
                              input=stdin, capture_output=True, text=True, errors="replace", timeout=LIMIT)
        self.used(" ".join(map(str, args[:2])))
        assert done.returncode >= 0 and "panicked at" not in done.stderr, f"{args[:2]} crashed: {one_line(done.stderr)}"
        return done.returncode, done.stdout, done.stderr

    def run(self, project, *args, **options):
        code, out, err = self.command(project, *args, **options)
        assert code == 0, f"`elastos {' '.join(map(str, args[:3]))}` failed: {one_line(err or out)}"
        return out


class Preview:
    """`elastos capsule dev`, with its own temporary folder so that what it leaves behind is seen."""

    def __init__(self, program, project, tmp=None):
        self.program = program
        self.tmp = tmp or Path(tempfile.mkdtemp(prefix="preview-", dir=project.parent))
        with (self.tmp.parent / f"{self.tmp.name}.log").open("wb") as errors:
            self.process = subprocess.Popen([program.elastos, "capsule", "dev", "--no-open", "--json"], cwd=project,
                                            env=dict(program.env, TMPDIR=str(self.tmp)), stdin=subprocess.DEVNULL,
                                            stdout=subprocess.PIPE, stderr=errors, start_new_session=True)
        try:
            ready, _, _ = select.select([self.process.stdout], [], [], LIMIT)
            line = self.process.stdout.readline() if ready else b""
            assert line, f"the preview did not start: {one_line((self.tmp.parent / f'{self.tmp.name}.log').read_text())}"
            self.said = json.loads(line)
            self.url = self.said["url"]
        except BaseException:
            self.__exit__()  # Python calls it only after a preview that did start
            raise
        program.used("capsule dev")

    def ask(self, path, body=None, **headers):
        """(status, body, headers) of one request, as the preview's own page sends it."""
        data = None if body is None else json.dumps(body).encode()
        sent = {"Content-Type": "application/json"} if data else {}
        sent.update({name.replace("_", "-"): value for name, value in headers.items()})
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            answer = opener.open(urllib.request.Request(self.url + path, data=data, headers=sent), timeout=60)
        except urllib.error.HTTPError as error:
            answer = error
        with answer:
            return answer.status, answer.read(), answer.headers

    def screen(self, *wanted, after=0):
        """The app's screen, once every wanted text is on it and it is newer than `after`."""
        deadline, seen = time.monotonic() + LIMIT, ""
        while time.monotonic() < deadline:
            status, body, _ = self.ask("/api/dev/frame")
            assert status == 200, f"the preview's screen answered {status}"
            frame, seen = json.loads(body), body.decode()
            if frame["revision"] > after and all(text in seen for text in wanted):
                return frame
            log = (self.tmp.parent / f"{self.tmp.name}.log").read_text(errors="replace")
            assert "run ended" not in log, f"the app stopped by itself: {one_line(log[log.index('run ended'):])}"
            time.sleep(0.1)
        raise TimeoutError(f"the preview never showed {wanted}: {one_line(seen)}")

    def send(self, kind, app, revision, action, token, **more):
        return self.ask(f"/api/dev/frame/{kind}", dict(app=app, revision=revision, action=action, **more),
                        **({"x_elastos_dev_token": token} if token else {}))[0]

    def stop(self, how=signal.SIGINT):
        """Ctrl-C, or a stop request: it ends by itself, its address closes, and its temporary store is gone."""
        port = int(self.url.rsplit(":", 1)[1])
        self.process.send_signal(how)
        assert self.process.wait(60) == 0, f"the preview ended with {self.process.returncode} after {how.name}"
        with contextlib.closing(socket.socket()) as probe:
            assert probe.connect_ex(("127.0.0.1", port)), "the preview still answers after its end"
        assert not list(self.tmp.iterdir()), f"the preview left files behind: {list(self.tmp.iterdir())}"

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()


def check_page(preview, meta):
    """The page and its two scripts: a strict policy, nothing inline, and scripts that match their stated digest."""
    status, page, headers = preview.ask("/")
    text, policy = page.decode(), headers["content-security-policy"]
    assert status == 200 and "default-src 'none'" in policy and "unsafe-inline" not in policy, f"weak page policy: {policy}"
    assert all("src=" in tag for tag in re.findall(r"<script[^>]*>", text)), "the page has a script inside it"
    scripts = dict(re.findall(r'(?:src|href)="(/loader/[^"]+\.js)"[^>]*integrity="sha256-([^"]+)"', text))
    assert set(scripts) == {"/loader/home-frame.js", "/loader/dev-shell.js"}, f"scripts without a digest: {scripts}"
    for path, stated in scripts.items():
        body = preview.ask(path)[1]
        assert base64.b64encode(hashlib.sha256(body).digest()).decode() == stated, f"{path} differs from its digest"
        if path.endswith("home-frame.js"):
            assert sha(body) == meta["loader_sha256"], "the preview names another page loader than it serves"
    assert meta["loader_verified"] is True


def check_build(program, project, built):
    """What `capsule build --json` said, before the signature adds its record."""
    bundle = project / "dist/bundle"
    assert Path(built["bundle_dir"]).samefile(bundle), f"the build names another folder: {built['bundle_dir']}"
    cid = json.loads(program.run(project, "stage-bundle", bundle))["cid"]
    assert built["bundle_cid"] == cid, f"the build names another content ID: {built['bundle_cid']}"


def preview(program, project, data, built, signed):
    """Start the preview, use the app in it as its page does, and stop it."""
    key = data / "publisher/signing.key"
    away = project.parent / "signing.key.away"
    os.rename(key, away)  # the preview has to work without the private key, so it cannot hold it
    try:
        with Preview(program, project) as shown:
            meta = json.loads(shown.ask("/api/dev/meta", sec_fetch_site="same-origin")[1])
            for name, want in (("bundle_cid", signed["cid"]), ("signer_did", signed["signer_did"]),
                               ("component_sha256", built["component_sha256"])):
                assert meta[name] == want, f"the preview shows another {name}: {meta[name]}"
            for name in ("bundle_cid", "signer_did", "app_name", "loader_sha256", "loader_verified"):
                assert shown.said[name] == meta[name], f"`capsule dev --json` and its page differ in {name}"
            assert "csrf_token" not in shown.said, "`capsule dev --json` prints the page's token"
            check_page(shown, meta)
            app, token = meta["capsule_id"], meta["csrf_token"]
            first = shown.screen("Starter", "Presses: 0")
            assert first["revision"] == 1, f"the first screen has revision {first['revision']}, not 1"
            controls = {(node["kind"], node.get("action")) for node in first["nodes"]}
            assert {("button", "increment"), ("composer", "note")} <= controls, f"the first screen has only {controls}"
            assert shown.send("press", app, first["revision"], "increment", None) == 403, "a press without the token worked"
            assert shown.ask("/api/dev/meta", sec_fetch_site="cross-site")[0] == 403, "another site can read the preview"
            assert shown.send("press", app, first["revision"], "increment", token) == 204, "the button did not work"
            pressed = shown.screen("Presses: 1", after=first["revision"])
            assert shown.send("submit", app, pressed["revision"], "note", token, text=SHOWN) == 204, "the text was refused"
            shown.screen("Presses: 1", SHOWN, after=pressed["revision"])
            shown.stop()
        assert not key.exists(), "the preview made a new private key"
    finally:
        os.rename(away, key)


def in_browser(program, project, signed, script):
    """A real browser opens the preview's page, presses the button and sends a text, at desktop and phone size.
    False when no browser for tests starts here. The script finds one as every product smoke does: first
    ELASTOS_PLAYWRIGHT_MODULE, then what scripts/test-behaviour.sh installs. After that the lab's own copy is tried."""
    real = Path(os.environ.get("V3_REAL_HOME", os.environ["HOME"]))
    node = shutil.which("node") or shutil.which("node", path=f"{real}/.local/bin:/opt/homebrew/bin")
    if not node:
        return False
    env = dict(os.environ, HOME=str(real))  # where the browser is; the program keeps the empty HOME
    lab = real / ".local/pw/node_modules/playwright-core/index.js"
    tries = [env]
    if "ELASTOS_PLAYWRIGHT_MODULE" not in env and lab.is_file():
        tries.append(dict(env, ELASTOS_PLAYWRIGHT_MODULE=str(lab)))
    with Preview(program, project) as shown:
        for env in tries:
            done = subprocess.run([node, str(script), shown.url, signed["cid"]], env=env, capture_output=True, text=True,
                                  timeout=LIMIT)
            if "BROWSER DID NOT START" not in done.stderr:
                break
        else:
            return False
        assert done.returncode == 0, f"the preview's page in a browser: {one_line(done.stderr)}"
        assert done.stdout.count("PASS desktop") == done.stdout.count("PASS phone") == 1, one_line(done.stdout)
        shown.stop()
    return True


def crash(program, project):
    """A preview that is killed leaves its store; the next preview removes it."""
    with Preview(program, project) as killed:
        killed.process.kill()
        killed.process.wait(60)
        left = set(killed.tmp.iterdir())
        assert left, "the killed preview left no store, so this test proves nothing"
    with Preview(program, project, killed.tmp) as shown:
        shown.screen("Presses: 0")
        assert not left & set(shown.tmp.iterdir()), "the store of the killed preview is still there"
        shown.stop()


def refused(program, project, code):
    """The preview refuses this app for this reason: no address, no screen, nothing left behind."""
    tmp = Path(tempfile.mkdtemp(prefix="refused-", dir=project.parent))
    ended, out, err = program.command(project, "capsule", "dev", "--no-open", "--json", env={"TMPDIR": str(tmp)})
    assert ended != 0 and not out, f"an app that must be refused ({code}) got a preview: {one_line(out)}"
    assert code in err, f"refused, but not for {code}: {one_line(err)}"
    assert not list(tmp.iterdir()), f"the refused preview left files behind: {list(tmp.iterdir())}"


def refusals(program, project, other_home):
    """An unsigned app, an app changed after signing, and an app that somebody else signed."""
    signature = project / "dist/bundle.sig.json"
    component = next((project / "dist/bundle").glob("*.component.wasm"))
    built = project / "dist/bundle.built.json"
    good, bytes_, listed = signature.read_bytes(), component.read_bytes(), built.read_bytes()
    signature.unlink()
    refused(program, project, "bundle_unsigned")
    signature.write_bytes(good)
    component.chmod(0o644)
    component.write_bytes(bytes_[:-1] + bytes([bytes_[-1] ^ 1]))
    refused(program, project, "bundle_signature_names_another_cid")
    component.write_bytes(bytes_)
    other_home.mkdir()
    record = project / "dist/bundle/record.json"
    mine = record.read_bytes()
    record.unlink()  # another person does not have this record; `sign` would refuse to keep it for them
    program.run(project, "capsule", "sign", env={"HOME": str(other_home), "XDG_DATA_HOME": str(other_home / "data")})
    refused(program, project, "bundle_signature_not_accepted")
    record.write_bytes(mine)
    signature.write_bytes(good)
    built.write_bytes(listed)


def change(program, project):
    """The developer's next round: change the source, build again, sign again, and see the new screen."""
    source = project / "src/lib.rs"
    source.write_text(source.read_text().replace('"Starter"', '"Second version"'))
    code, _, err = program.command(project, "capsule", "build")
    assert code != 0 and "--replace" in err, f"a second build did not name the option it needs: {one_line(err)}"
    program.run(project, "capsule", "build", "--replace")
    kept = [path.name for path in (project / "dist").iterdir() if "kept" in path.name]
    assert not kept, f"an unchanged signed build was not replaced but kept: {kept}"
    refused(program, project, "bundle_signature_names_another_cid")
    program.run(project, "capsule", "sign")
    with Preview(program, project) as shown:
        shown.screen("Second version", "Presses: 0")
        shown.stop(signal.SIGTERM)


def record_refusal(program, project, data):
    """A program that changed after its signed record was made is refused, also when the bundle's signature is right.

    The record lies beside the program (`capsule sign`), or inside it (`capsule build --sign-key-file`). False when this
    program cannot put one inside."""
    key, bundle = data / "publisher/signing.key", project / "dist/bundle"

    def change_after_record():
        component = next(bundle.glob("*.component.wasm"))
        component.chmod(0o644)
        with component.open("ab") as out:
            out.write(b"\x00\x05\x04demo")  # one more valid section
        code, _, err = program.command(project, "capsule", "sign")
        assert code != 0 and "does not verify" in err, f"`capsule sign` signed a changed program: {one_line(err)}"
        cid = json.loads(program.run(project, "stage-bundle", bundle))["cid"]
        made = json.loads(program.run(project, "sign-payload", "--domain", "elastos.capsule.bundle.v1", "--key", key,
                                      stdin=cid))
        (project / "dist/bundle.sig.json").write_text(
            json.dumps(dict(made, schema="elastos.capsule.bundle-signature/v1", cid=cid)))
        refused(program, project, "bundle_record_hash_mismatch")

    assert (bundle / "record.json").is_file(), "`capsule sign` wrote no record of the program"
    change_after_record()
    if "--sign-key-file" not in program.run(project, "capsule", "build", "--help"):
        return False
    program.run(project, "capsule", "build", "--replace", "--sign-key-file", key)
    program.run(project, "capsule", "sign")
    assert not (bundle / "record.json").exists(), "a program with its record inside got a second one"
    with Preview(program, project) as shown:
        shown.screen("Presses: 0")
        shown.stop()
    change_after_record()
    return True


def offline():
    return os.environ.get("CARGO_NET_OFFLINE") == "true"


def with_new_developer(source, journey):
    """Run journey(program, folder, data) with one program, an empty HOME and no checkout. The seconds it took."""
    began = time.monotonic()
    folder = Path(tempfile.mkdtemp(prefix="elastos-app-journey-")).resolve()
    home, elastos = folder / "home", folder / "elastos"
    home.mkdir()
    shutil.copy2(source, elastos)
    real = Path.home()
    env = {key: os.environ[key] for key in ("PATH", "LANG", "CARGO_NET_OFFLINE", "RUSTUP_TOOLCHAIN") if key in os.environ}
    # An empty crate cache, as on a new computer, unless this machine may not download.
    env.update(HOME=str(home), RUSTUP_AUTO_INSTALL="0", RUSTUP_HOME=os.environ.get("RUSTUP_HOME", f"{real}/.rustup"),
               CARGO_HOME=os.environ.get("CARGO_HOME", f"{real}/.cargo") if offline() else str(folder / "cargo"))
    data = home / ("Library/Application Support" if sys.platform == "darwin" else ".local/share") / "elastos"
    try:
        journey(Program(elastos, env), folder, data)
        took = time.monotonic() - began
        assert took < LIMIT, f"the journey took {took:.0f} s; the limit is 10 minutes"
        return took
    finally:
        shutil.rmtree(folder, ignore_errors=True)


def main(source, record_missing):
    tried = []

    def journey(program, folder, data):
        project = folder / "demo-app"
        program.run(folder, "capsule", "init", "demo-app")
        built = json.loads(program.run(project, "capsule", "build", "--json"))
        check_build(program, project, built)
        signed = json.loads(program.run(project, "capsule", "sign", "--json"))
        preview(program, project, data, built, signed)
        refusals(program, project, folder / "someone-else")
        crash(program, project)
        change(program, project)
        tried.append(record_refusal(program, project, data))

    took = with_new_developer(source, journey)
    where = f"on {os.uname().sysname} {os.uname().machine}, " + (
        "with the crates of this machine" if offline() else "from an empty crate cache")
    if tried != [True]:
        print(f"app journey INCOMPLETE {where}: this program puts no record inside an app, so an app whose inner record "
              f"was changed was NOT TRIED. Everything else works, in {took:.0f} s")
        return 0 if record_missing else 1
    print(f"app journey PASS in {took:.0f} s {where}: create, build, sign, preview, use, change, stop, and every refusal")
    return 0


if __name__ == "__main__":
    known = "--inner-record-may-be-missing"
    rest = [word for word in sys.argv[1:] if word != known]
    if len(rest) != 1:
        raise SystemExit(__doc__)
    sys.exit(main(Path(rest[0]).resolve(strict=True), known in sys.argv))
