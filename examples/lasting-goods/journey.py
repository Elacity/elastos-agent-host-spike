#!/usr/bin/env python3
"""The five steps of README.md on two installed Homes, as their owners do them.

  journey.py --bin DIR   DIR holds elastos, elastos-component-worker, bundle-cid and Home's other programs,
                         as scripts/v3-installed-binary-acceptance.sh --build-only leaves them
  --off-line             on Linux, with Python 3.12: both Homes run without any way out of the computer

The maker of the calendar is gone: the key that signed it was thrown away on the
day it was made.
"""
import argparse
import os
from pathlib import Path
import shutil
import socket
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
SHELF = ROOT / "elastos/goods/3.0"
CALENDAR = SHELF / "perpetual-calendar"
sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))


def text(frame):
    """Every word on an app's screen."""
    def walk(value):
        if isinstance(value, dict):
            for key, inside in value.items():
                yield from [inside] if key == "text" and isinstance(inside, str) else walk(inside)
        elif isinstance(value, list):
            for inside in value:
                yield from walk(inside)
    return " ".join(walk(frame.get("nodes", [])))


def files(folder):
    return {str(file.relative_to(folder)): file.read_bytes() for file in sorted(folder.rglob("*")) if file.is_file()}


def row(home, name):
    """The app as Marketplace gets it."""
    catalog = home.ok("/api/capsules/catalog")
    return next(row for row in catalog["capsules"] if row["name"] == name and row.get("active_cid"))


def approve_maker(home, app_name):
    """The owner reads who made the app and approves the maker's key with the passkey."""
    base = "/api/home/publisher-trust/"
    (asked,) = home.ok(base + "waiting", {})["requests"]
    assert asked["app_name"] == app_name, asked
    proof = home.step_up("home.publisher-trust.approve", {name: asked[name] for name in ("request_id", "did", "fingerprint")})
    home.ok(base + "approve", {"request_id": asked["request_id"], "step_up_token": proof})
    return asked["fingerprint"]


def open_copy(home, folder, name, version):
    """`elastos lasting open`: the owner approves the maker's key, then the app, and opens it from Home."""
    code, out, err = home.command("lasting", "open", folder)
    assert code and "compare the key and approve it" in err, f"an app of an unknown maker was taken: {out} {err}"
    key = approve_maker(home, name)
    assert f"Maker's key: {key}" in out, f"the command and Home name two keys: {key}, {out}"
    assert f"(key {key})" in err and "did:" not in out + err, f"the refusal names the key in another way: {out} {err}"
    code, out, err = home.run_approved(f"Install {name} {version}.", "lasting", "open", folder)
    assert code == 0, f"the copy does not open: {err or out}"
    assert "did:" not in out + err and f'Open "{name}" in Home.' in out, f"these are no words for a person: {out} {err}"
    return home.open_from_launcher(name, row(home, name)["active_cid"])


def turn_pages(home, app):
    """The calendar shows the month it was made in. The person turns one page."""
    home.press(app, "next", home.frame(app, "December 2026")["revision"])
    return text(home.frame(app, "January 2027"))


def go_off_line():
    """This process and all that it starts get a network of their own, in which there is only this computer."""
    user, group = os.getuid(), os.getgid()
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNET)
    Path("/proc/self/setgroups").write_text("deny")
    Path("/proc/self/uid_map").write_text(f"{user} {user} 1")
    Path("/proc/self/gid_map").write_text(f"{group} {group} 1")
    import fcntl
    get_flags, set_flags, up = 0x8913, 0x8914, 1
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        entry = fcntl.ioctl(probe, get_flags, struct.pack("16sh22x", b"lo", 0))
        flags = struct.unpack("16sh22x", entry)[1]
        fcntl.ioctl(probe, set_flags, struct.pack("16sh22x", b"lo", flags | up))
        names = [name for _, name in socket.if_nameindex()]
        assert names == ["lo"], f"there is another way out: {names}"
        try:
            probe.connect(("192.0.2.1", 53))
        except OSError:
            print("0. This computer is off line.")
        else:
            raise AssertionError("this computer still knows a way out")


def journey(first, second, shelf):
    first.start()
    first.enrol()
    code, _, err = first.command("lasting", "check", CALENDAR)
    assert code and "elastos config set lasting_goods true" in err, f"it is not off by default: {err}"
    print("1. It is off until the owner turns it on.")
    first.run("config", "set", "lasting_goods", "true")
    said = first.run("lasting", "check", CALENDAR)
    assert "the maker's signature holds" in said and "It needs nobody else." in said, said
    print("2. The copy is whole, and it needs nobody else:\n" + "\n".join("     " + line for line in said.splitlines()))
    key = said.partition("Maker's key: ")[2].split()[0]
    damaged = shelf / "damaged"
    shutil.copytree(CALENDAR, damaged)
    program = damaged / "bundle/perpetual-calendar.component.wasm"
    program.write_bytes(program.read_bytes().replace(b"January", b"Januarx", 1))
    code, _, err = first.command("lasting", "open", damaged)
    assert code and "not the ones its maker signed. Do not open it." in err, f"a changed app was taken: {err}"

    app = open_copy(first, CALENDAR, "perpetual-calendar", "1.0.0")
    screen = turn_pages(first, app)
    print(f"3. The app runs in Home: {screen[:70]}…")
    note = row(first, "perpetual-calendar")["maker_note"]
    assert "does not know where to ask its maker" in note, note
    assert note in first.run("lasting", "list"), "the command and Marketplace say two things"
    print(f"4. Marketplace says: {note}")

    kept = first.run("lasting", "keep", "perpetual-calendar", "--into", shelf)
    folder = shelf / "perpetual-calendar-1.0.0"
    assert str(folder) in kept, kept
    original = {name: data for name, data in files(CALENDAR).items() if name != "tape.jsonl"}
    copied = files(folder)
    told = copied.pop("READ-ME.txt").decode()
    assert "did:" not in told and f"Home shows it as {key}, " in told, told
    assert copied == original, "the copy is not what the maker signed"
    first.stop()
    shutil.rmtree(first.folder)

    second.start()
    second.enrol()
    second.run("config", "set", "lasting_goods", "true")
    again = turn_pages(second, open_copy(second, folder, "perpetual-calendar", "1.0.0"))
    assert again == screen, f"the second Home shows another calendar: {again}"
    print("5. The first Home is gone. A second one opened the kept copy, and the screen is the same.")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--off-line", action="store_true")
    options = parser.parse_args()
    # The signer of the test release refuses a folder that other users can write above, such as /tmp.
    safe = Path.home() / ".cache/elastos-lasting-journey"
    safe.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=safe) as work:
        os.environ.update(V3_BIN=str(options.bin.resolve()), V3_WORK=work, V3_SAFE=str(safe), V3_START="gateway")
        import v3home
        homes = [v3home.Home(Path(work) / name) for name in ("first", "second")]
        shelf = Path(work) / "shelf"
        shelf.mkdir()
        try:
            for home in homes:
                home.install()
            if options.off_line:
                go_off_line()
            journey(*homes, shelf)
        finally:
            for home in homes:
                home.stop()
    print("The journey is complete.")


if __name__ == "__main__":
    main()
