#!/usr/bin/env python3
"""Opens a website in the real Browser of an installed Home. No path of run.py does: their Homes have no Browser image.

  real_browser.py INPUT [--url URL] [--words WORDS]

INPUT is what scripts/prepare-release-platform.sh prepared on this Mac or ARM Linux computer. A second Home publishes it
on this computer, signed with a key of this test, and gives every part out of its own store. A person's Home is installed
from there with the installer of a release, and a real browser signs up, opens Browser, says yes to its question and opens
URL. A passed test saw URL in Browser's address field, its machine at that address with WORDS in the title, and a picture
of it in motion.

It says one of three things: PASS, FAIL, or NO RESULT. Without an image of Browser in INPUT, or on a computer that
cannot give Browser what it needs, there is no result, and never a pass. Exit code 0, 1 or 3.

On Linux `elastos setup --browser` asks this computer's administrator for Browser's private connection. The test puts
this computer back as it was, and never says PASS when it could not.
"""
import argparse
import contextlib
import json
import os
import pwd
import select
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import time
import traceback
import urllib.request
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parent
sys.path.insert(0, str(HERE))
IMAGE = "browser-vm-image"
KVM = Path("/dev/kvm")
HELPER = Path("/usr/local/lib/elastos/browser-vm-linux-network.py")  # what the setup leaves for root, and for whom:
STATE = Path("/var/lib/elastos-browser")
SETUP_ENDS = 1800  # seconds
ROOT_PART_ENDS = 120  # seconds, for what the setup runs as root, after the setup itself was ended
ENDS = (signal.SIGTERM, signal.SIGHUP, signal.SIGINT)
DIRECT = {"ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_CARRIER_MDNS": "0"}  # these Homes meet on this computer only


class NoResult(Exception):
    pass


class Ended(BaseException):
    """Somebody ends this test. No handler of an ordinary failure on the way takes it for one."""


def end_by_signal(*_):
    raise Ended("the test was ended by a signal")


def only_clean_up():
    """From here on the test only puts things back and ends. A signal must not break that off in the middle."""
    for how in ENDS:
        signal.signal(how, lambda *_: None)


def image_of(prepared, platform):
    """The Browser image of this release. A test release has a stand-in of a few words, and nothing can start from it."""
    rows = json.loads((prepared / "components.json").read_text())["external"]
    row = rows.get(IMAGE, {}).get("platforms", {}).get(platform)
    if not row:
        raise NoResult(f"no image: this release has no Browser image for {platform}")
    if row.get("vm_image", {}).get("size", 0) < 1 << 28:
        raise NoResult("no image: the Browser image of this release is a stand-in, and nothing can start from it")
    return rows


def store(home, prepared, rows, platform):
    """The publisher's Home gets the release's own kubo, the store that a published release is given out of."""
    row = rows["kubo"]["platforms"][platform]
    with tarfile.open(prepared / "artifacts" / row["release_path"]) as package:
        package.extractall(home.data / "capsules")
    shutil.copy2(home.data / "capsules" / row["extract_path"], home.data / "bin/kubo")
    home.complete()


def stored(home, files):
    """{file: its number in the publisher's store}. The files go in as `ipfs_add` of publish-release.sh puts them there."""
    asked = [{"op": "init", "config": {}}, *({"op": "add_path", "path": str(file), "pin": True} for file in files),
             {"op": "shutdown"}]
    done = subprocess.run([str(home.data / "bin/ipfs-provider")], input="".join(json.dumps(one) + "\n" for one in asked), text=True,
                          # It takes files from Home's own folder and from TMPDIR, where that script has the release.
                          env=dict(home.env, ELASTOS_DATA_DIR=str(home.data), TMPDIR=str(files[0].parent)), cwd=home.folder,
                          capture_output=True, timeout=600)
    told = [json.loads(line) for line in done.stdout.splitlines() if line.strip()]
    if done.returncode or len(told) != len(asked) or any(one.get("status") != "ok" for one in told):
        raise NoResult(f"the publisher's store did not take the release: {[one for one in told if one.get('status') != 'ok'][:1]} "
                       f"{done.stderr[-300:]}")
    return {file: one["data"]["cid"] for file, one in zip(files, told[1:])}


def publish(home, prepared, work, platform, bundle_cid):
    """This Home publishes the release, signed with a key of this test: numbered as `publish-release.sh` does it, and given
    out with the publisher's own command. The key's name."""
    import v3home
    release_tool = v3home.script("test-release")
    inputs, signer = release_tool.inputs, release_tool.signer
    signed_for = next(name for name, (setup, *_) in inputs.PLATFORMS.items() if setup == platform)
    version = json.loads((prepared / "platform-input.json").read_text())["version"]
    program = prepared / "artifacts" / f"elastos-{signed_for}"
    release_tool.make_key(work / "key")
    key = release_tool.Key(program, work / "key")
    os.environ["ELASTOS_BUNDLE_CID_BIN"] = str(bundle_cid)
    os.environ.update(v3home.with_git({}))  # the check of the release asks which files Browser's image is made of
    record = inputs.stage_inputs([f"{signed_for}={prepared}"], version, work / "release", signed_for)
    files = work / "release/artifacts"
    cids = {file.name: cid for file, cid in stored(home, [files / name for name in record["files"]]).items()}
    manifest = json.loads(inputs.prepared_components_bytes(work / "release", record, cids))
    # Nobody else than these two Homes: no network of other people. The company's list of AI models comes along as it is.
    if manifest.pop("collaboration_network", None):
        (files / "collaboration-network-release-v1.json").unlink()
    components = (json.dumps(manifest, indent=2) + "\n").encode()
    listed = files / f"components-{signed_for}.json"
    listed.write_bytes(components)
    now, installer = int(time.time()), (SCRIPTS / "install.sh").read_bytes()
    binary = record["files"][program.name]
    release = {"schema": "elastos.release/v1", "version": version, "channel": "canary", "released_at": now,
               "source": {name: record["source"][name] for name in ("commit", "tree")}, "prev_release_cid": None,
               "installer_sha256": signer.sha256(installer), "changes": ["A test of Browser."], "platforms": {signed_for: {
                   "components": {"cid": stored(home, [listed])[listed], "sha256": signer.sha256(components), "size": len(components)},
                   "binary": {"cid": cids[program.name], "sha256": binary["sha256"], "size": binary["size"]}}}}
    records = signer.capsule_record_payloads(manifest, key.did, version)
    signed = signer.signed_release_bytes(release, records, key.did, key.sign, signer.agent_app_payloads(manifest, records, key.did))
    head = {"schema": "elastos.release.head/v1", "version": version, "channel": "canary", "updated_at": now,
            "latest_release_cid": signer.unixfs_metadata_cid(signed), "release_sha256": signer.sha256(signed),
            "signer_did": key.did, "prev_head_cid": None}
    (files / "release.json").write_bytes(signed)
    (files / "release-head.json").write_bytes(signer.envelope_bytes("elastos.release.head.v1", head, key.did, key.sign))
    (files / "install.sh").write_bytes(installer)
    code, out, err = home.command("publish-release", "--version", version, "--channel", "canary", "--publisher-did", key.did,
                                  "--signed-publication", files, "--ipfs-provider-bin", home.data / "bin/ipfs-provider")
    if code:  # the publisher's own command reads scripts/publish-release.sh where this program was built
        raise NoResult(f"the publisher's Home did not publish the release: {v3home.said(err or out)}")
    shutil.rmtree(work / "release")
    return key.did


def seed(work, prepared, rows, platform, bundle_cid):
    """The publisher's Home on this computer, and what an installer has to know of it."""
    import v3home

    def lay_out(home):
        with (home.data / "config.toml").open("a") as config:
            config.write("gateway_public_publisher_bootstrap = true\n")
        # An installer keeps the release of this Home here. Without it Home would take the one that it publishes for it.
        (home.data / "installation").mkdir(mode=0o700)
        for name in ("release.json", "release-head.json"):
            (home.data / "installation" / name).touch(mode=0o600)
        store(home, prepared, rows, platform)
    home = v3home.Home(work / "publisher").install(lay_out)
    shutil.rmtree(home.data / "ElastOS/SystemServices/Publisher")  # so far that is its own release
    did = publish(home, prepared, work, platform, bundle_cid)
    home.start(env=DIRECT, port=v3home.own_port())  # port 8090 is for the person's Home
    address = f"http://127.0.0.1:{home.port}"
    with urllib.request.urlopen(address + "/.well-known/elastos/carrier-bootstrap.json?role=publisher", timeout=60) as reply:
        told = json.load(reply)
    return {"ELASTOS_PUBLISHER_GATEWAY": address, "ELASTOS_MAINTAINER_DID": did,
            "ELASTOS_SOURCE_CONNECT_TICKET": told["ticket"], "ELASTOS_PUBLISHER_NODE_ID": told["node_id"]}


def new_home(work):
    import v3home
    home = v3home.Home(work / "person")
    home.folder.mkdir(mode=0o700)
    home.elastos = home.folder / ".local/bin/elastos"  # where the installer puts it
    return home


def install(home, work, source):
    """The person's Home, put there by the installer that the publisher's Home gives out. Nothing of it lies here before."""
    import v3home
    if home.data.exists():
        raise NoResult("part of the person's Home was there before the installer, so nothing shows that it was downloaded")
    script = home.folder / "install.sh"
    with urllib.request.urlopen(source["ELASTOS_PUBLISHER_GATEWAY"] + "/install.sh", timeout=60) as reply:
        script.write_bytes(reply.read())
    done = subprocess.run(["/bin/bash", str(script)], env={**home.env, **DIRECT, **source}, cwd=home.folder,
                          stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=3600)
    (work / "install.log").write_text(done.stdout + done.stderr)
    assert done.returncode == 0 and "Browser preparation is incomplete" not in done.stdout, \
        f"the installer did not end well, see {work}/install.log: {v3home.said(done.stdout + done.stderr)}"


def as_root(*command, **more):
    done = subprocess.run(["sudo", "-n", *map(str, command)], capture_output=True, text=True, timeout=120, **more)
    return "" if done.returncode == 0 else (done.stderr or done.stdout).strip() or f"{command[0]} ended with {done.returncode}"


def as_it_lies(helper):
    """What the file holds and who may use it, or None."""
    return (helper.read_bytes(), f"{helper.stat().st_mode & 0o7777:o}") if helper.exists() else None


def put_back(home, state, helper):
    """This computer as it was before the setup. Says what is left, or nothing."""
    home.stop()  # the connection is not taken away while a machine uses it
    said = ""
    if not state[1] and state[0].exists():
        name = pwd.getpwuid(os.getuid()).pw_name
        for _ in range(30):  # the machine of a stopped Home needs some seconds to end
            said = as_root("/usr/bin/python3", "-I", HELPER, "remove", "--user", name, input="y\n")
            if not state[0].exists():
                break
            time.sleep(2)
        else:
            return f"Browser's private connection is still there ({said}). Take it away with: " \
                   f"sudo /usr/bin/python3 -I {HELPER} remove --user {name}"
    if helper is None and HELPER.exists():
        said = as_root("rm", "-f", HELPER)
    elif as_it_lies(HELPER) != helper:
        # A name of its own: whatever else lies there belongs to somebody.
        kept, new = home.folder.parent / "helper-before.py", HELPER.with_name(f".{HELPER.name}.{uuid.uuid4().hex}")
        kept.write_bytes(helper[0])
        said = as_root("cp", kept, new) or as_root("chmod", helper[1], new) or as_root("mv", "-f", new, HELPER)
        if said:
            as_root("rm", "-f", new)
    if as_it_lies(HELPER) != helper:
        return f"{HELPER} is another one than before ({said})"
    return ""


def group_ended(pid, within):
    """Whether every program of this process group ends in time. Those of root count too, though nobody here may end them."""
    until = time.monotonic() + within
    while time.monotonic() < until:
        try:
            os.killpg(pid, 0)
        except ProcessLookupError:
            return True
        except PermissionError:
            pass
        time.sleep(0.1)
    return False


def run_setup(home, ends, left):
    """`elastos setup --browser` in a terminal, with a yes to its one question: (how it ended, what it said). It has ended
    afterwards, with what it runs as root, also when somebody ends this test. Otherwise `left` says so."""
    import pty
    asked, told, done = b"Continue? [y/N]", b"", (0, 0)
    pid, terminal = pty.fork()
    if pid == 0:
        os.chdir(home.folder)
        os.execve(home.elastos, [str(home.elastos), "setup", "--browser"], {**home.env, **DIRECT})
    until = time.monotonic() + ends
    try:
        with contextlib.suppress(OSError):  # the terminal ends with the program
            while select.select([terminal], [], [], max(0, until - time.monotonic()))[0]:
                words = os.read(terminal, 65536)
                if not words:
                    break
                if asked in told + words and asked not in told:
                    os.write(terminal, b"y\n")
                told += words
        while not (done := os.waitpid(pid, os.WNOHANG))[0] and time.monotonic() < until:
            time.sleep(0.1)
    finally:
        ended = done[0]
        if not ended:
            only_clean_up()
            os.kill(pid, signal.SIGKILL)
            done = os.waitpid(pid, 0)
        os.close(terminal)  # tells what it runs as root to end
        if not ended and not group_ended(pid, ROOT_PART_ENDS):
            left.append(f"`elastos setup --browser` still runs and may change it again. End it with: sudo kill -- -{pid}")
    if not ended:
        told += f"\nit did not end within {ends} seconds".encode()
    return os.waitstatus_to_exitcode(done[1]), told.decode(errors="replace")


@contextlib.contextmanager
def host_access(home, left):
    """On Linux the person turns Browser on, and this computer's administrator says yes. `left` gets what stays of it."""
    if sys.platform == "darwin":
        yield
        return
    if not KVM.exists():
        raise NoResult("this computer has no KVM, and Browser needs it")
    if as_root("true"):
        raise NoResult("Browser needs the administrator of this computer once, and this user cannot act as one")
    state = STATE / f"{os.getuid()}.json"
    before = (state, state.exists())
    # The setup puts the helper of its own release there, also on a computer that is ready.
    helper = as_it_lies(HELPER)
    ready = ["/usr/bin/python3", "-I", str(home.data / "scripts" / HELPER.name), "check", "--data-dir", str(home.data)]
    if before[1] and subprocess.run(ready, capture_output=True, timeout=120).returncode:
        raise NoResult("this computer was set up for the Browser of another release. The setup would change that, and "
                       "this test could not put it back")
    try:
        ended, told = run_setup(home, SETUP_ENDS, left)
        (home.folder.parent / "setup-browser.log").write_text(told)
        assert ended == 0, f"`elastos setup --browser` ended with {ended}: {told[-400:]}"
        yield
    finally:
        only_clean_up()
        try:
            left += filter(None, [put_back(home, before, helper)])
        except Exception as error:  # noqa: BLE001 - what the test found before stays the first thing to say
            left.append(f"{type(error).__name__}: {error}")


def look(home, work, arguments):
    """The part of the person, in a real browser."""
    import run
    import v3home
    node, module = run.node_program(), run.browser_module(v3home.ROOT)
    if not node or not module:
        raise NoResult("a browser or node is missing on this computer (ELASTOS_PLAYWRIGHT_MODULE)")
    try:
        urllib.request.urlopen(arguments[0], timeout=60).close()
    except OSError as error:
        raise NoResult(f"this computer itself does not reach {arguments[0]}: {error}") from None
    done = subprocess.run([node, str(HERE / "real_browser.mjs"), home.origin, str(work), *arguments],
                          env={**os.environ, "ELASTOS_PLAYWRIGHT_MODULE": module}, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          text=True, timeout=1800)
    print(done.stdout, end="", flush=True)
    if done.returncode == 3:
        raise NoResult(next((json.loads(line)["why"] for line in done.stdout.splitlines() if '"NO RESULT"' in line),
                            "the test's own browser did not start"))
    assert done.returncode == 0, next((json.loads(line)["why"] for line in done.stdout.splitlines() if '"FAIL"' in line),
                                      f"the browser part ended with {done.returncode}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("input", type=Path)
    parser.add_argument("--bundle-cid", type=Path, required=True, help="the bundle-cid program of the same source")
    parser.add_argument("--url", default="https://example.com/")
    parser.add_argument("--words", default="Example Domain")
    parser.add_argument("--work", type=Path, help="keep everything here (default: a new folder that goes at the end)")
    args = parser.parse_args()
    os.umask(0o022)
    # As in run.py: the signer's helper must not sit where other users can write.
    safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
    safe.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = args.work.resolve() if args.work else Path(tempfile.mkdtemp(prefix="real-browser-", dir=safe)).resolve()
    work.mkdir(exist_ok=True)
    state, why, homes, home, left = "PASS", f"Browser opened {args.url}", [], None, []
    try:
        for how in ENDS:  # who ends this test finds the computer as it was, too
            signal.signal(how, end_by_signal)
        import v3home
        homes = v3home.HOMES
        platform = v3home.Home.platform_key()
        rows = image_of(args.input, platform)
        programs = work / "programs"
        programs.mkdir()
        for name, row in rows.items():
            here = row.get("platforms", {}).get(platform, {})
            if row.get("install_path") == f"bin/{name}" and here.get("release_path") and not here.get("extract_path"):
                (programs / name).symlink_to((args.input / "artifacts" / here["release_path"]).resolve())
        (programs / "elastos").symlink_to(next((args.input / "artifacts").glob("elastos-a*-*")).resolve())
        (programs / "bundle-cid").symlink_to(args.bundle_cid.resolve(strict=True))
        import run
        # The publisher's Home packs the apps of the release with node, as in run.py.
        os.environ.setdefault("V3_NODE", run.node_program() or "")
        os.environ.update(V3_WORK=str(work), V3_BIN=str(programs), V3_SAFE=str(safe))
        source = seed(work, args.input, rows, platform, args.bundle_cid.resolve())
        home = new_home(work)
        install(home, work, source)
        with host_access(home, left):
            home.start(env=DIRECT)
            look(home, work, [args.url, args.words])
            home.stop()
    except (Exception, Ended) as error:  # noqa: BLE001 - only an assertion about the person's Home says that Browser fails
        (work / "stopped.log").write_text(traceback.format_exc())
        state = "FAIL" if home and isinstance(error, AssertionError) else "NO RESULT"
        why = str(error) if str(error) and isinstance(error, (NoResult, Ended, AssertionError)) else f"{type(error).__name__}: {error}"
    finally:
        only_clean_up()
        for home in homes:
            home.stop()
    faults = [fault for home in homes for fault in home.faults]
    if state == "PASS" and faults:
        state, why = min(faults)
    if left:
        state = "NO RESULT" if state == "PASS" else state
        why = f"This computer is not as it was before the test: {'; '.join(left)}. And: {why}"
    print(f"{state}: {' '.join(why.split())[:900]}")
    if not args.work and state != "FAIL":
        shutil.rmtree(work, ignore_errors=True)
    elif state == "FAIL":
        print(f"what the test saw is in {work}")
    sys.exit({"PASS": 0, "FAIL": 1}.get(state, 3))


if __name__ == "__main__":
    main()
