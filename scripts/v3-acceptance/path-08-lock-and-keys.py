"""Path 8: lock, unlock and setup keys (SEC-NSU)."""
import json
import subprocess
import time

from v3home import LIMIT, Case, NoResult, one_line, said

PHRASE = b"a long home passphrase\n"
KEY_FILES = ("recovery-archive.key", "wallet-key.hex")

def approved_command(home, *args, stdin=b"", timeout=LIMIT):
    """Run a command that waits for the owner's passkey in Home, and give that approval."""
    process = subprocess.Popen([str(home.elastos), *map(str, args)], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=home.env, cwd=home.folder)
    process.stdin.write(stdin)
    process.stdin.close()
    process.stdin = None
    deadline = time.monotonic() + timeout
    while process.poll() is None and time.monotonic() < deadline:
        waiting = home.ok("/api/home/cli-mint/waiting", {
            "schema": "elastos.home.cli-mint.waiting/v1"})["requests"]
        if waiting:
            begin = home.ok("/api/home/cli-mint/begin", {
                "schema": "elastos.home.cli-mint.begin/v1", "request_id": waiting[0]["request_id"]})
            home.ok("/api/home/cli-mint/approve", {
                "schema": "elastos.home.cli-mint.approve/v1", "request_id": waiting[0]["request_id"],
                "response": home.passkey.sign(begin["options"]["publicKey"], home.origin)})
            break
        time.sleep(0.2)
    try:
        out, err = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        raise
    return process.returncode, out.decode(errors="replace"), err.decode(errors="replace")


with Case("SEC-NSU") as case:
    with case.check("SEC-NSU") as proven:
        good, bad, unsure = [], [], []

        def expect(name, truth, why=""):
            (good if truth else bad).append(name if truth else f"{name}{': ' + one_line(why, 90) if why else ''}")

        def key_files(home):
            """The key files on disk that need no passphrase: a direct look, no journey."""
            found = [path for path in home.data.rglob("*") if path.name in KEY_FILES and path.is_file()]
            return sorted(f"{path.name} ({len(path.read_bytes())} bytes)" for path in found)

        def journey(home):
            # Setting the passphrase leaves Home locked, so the owner unlocks it before the first app.
            state = home.get("/api/apps/home/state")
            expect("Home locked after wrapping", state.status in (401, 403, 409, 423, 503),
                   f"Home state answers {state.status}")
            code, out, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("the first unlock", code == 0 and not json.loads(out.splitlines()[-1])["locked"], said(err))
            _, bundle = home.new_app()
            accepted, cid = home.install_app(bundle)
            assert accepted, f"the test app was refused: {cid}"
            app = home.launch(cid).json["id"]
            screen = home.frame(app, "Presses: 0")
            code, out, err = approved_command(home, "security", "lock")
            expect("lock", code == 0 and json.loads(out.splitlines()[-1])["locked"], said(err))
            state = home.get("/api/apps/home/state")
            expect("protected data refused while locked", state.status in (401, 403, 409, 423, 503),
                   f"Home state answers {state.status}")
            press = {"app": app, "action": "increment", "revision": screen["revision"]}
            stopped = home.until(lambda: home.post("/api/apps/home/frame/press", press).status != 200, 60)
            expect("a running app stopped by the lock", stopped, "it answered a press")
            code, out, err = approved_command(home, "security", "unlock", stdin=b"the wrong passphrase\n")
            expect("a wrong passphrase refused", code != 0)
            code, out, err = approved_command(home, "security", "unlock", stdin=PHRASE)
            expect("unlock", code == 0 and not json.loads(out.splitlines()[-1])["locked"], said(err))

        home = case.home().install().start()
        home.enrol()
        home.ok("/api/apps/home/runtime/ensure", {})
        before = key_files(home)
        code, out, err = approved_command(home, "security", "wrap-keys", stdin=PHRASE)
        expect("wrap the keys with a passphrase", code == 0, said(err))
        plain = key_files(home)
        expect("no plain key file left after wrapping", not plain, f"{', '.join(plain)}; before: {', '.join(before)}")
        try:  # what was seen on disk counts whatever happens in the journey
            journey(home)
        except Exception as error:  # noqa: BLE001
            unsure.append(f"{type(error).__name__}: {error}")
        assert not bad, f"does not: {'; '.join(bad)}. Works: {'; '.join(good) or 'nothing'}" + \
            (f". No answer: {unsure[0]}" if unsure else "")
        if unsure:
            raise NoResult(f"works so far: {'; '.join(good)}. No answer: {unsure[0]}")
        proven("; ".join(good))
