#!/usr/bin/env python3
"""A test release of our own: the same programs and pages as a release, under another key and channel, without a server.

  test-release.py key FILE
      Make the key of the test releases. It never overwrites a file and never prints the key.
  test-release.py no-browser FILE
      prepare-release-platform.sh wants a Browser image on Mac and ARM Linux. A test release ships none, so this makes
      a package that only says so. Pack leaves it out with the rest of Browser.
  test-release.py pack [--connections] --version V --key FILE --program ELASTOS --bundle-cid HELPER --address URL --output DIR PLATFORM=INPUT...
      Sign the prepared inputs of prepare-release-platform.sh and write the files that go to URL.

What people run is `curl -fsSL URL/install.sh | bash`. The official installer asks the publisher's own server for the
parts of Home. This one brings them in one file for each system, and Home finds them where it keeps the parts of its
release. A test release has no server, so what needs one is left out of it: Browser, the AI models of the official list,
and the network that chats and the Community room use. Paid content stays off, as in every Home whose owner did not turn it on.
"""
import argparse
import importlib.util
import io
import json
import os
import re
import secrets
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
CHANNEL = "elacity-test"
VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+-alpha\.[0-9]+\+elacity-test")
ADDRESS = re.compile(r"https://[A-Za-z0-9.-]+(/[A-Za-z0-9._-]+)*|http://127\.0\.0\.1:[0-9]{1,5}")
NOTICE = ("This is a test version from Elacity, not the official release. Keep nothing in this Home that you have nowhere "
          "else. To update it, run the install command again.")
# What needs a server, and what is off, is left out. The signed list of parts names it, Home reads the names there and
# shows no way to such a part (elastos-server/src/release_left_out.rs), and the installer says the words.
LEFT_OUT = {"browser": "Browser", "people": "chats and sharing with other people",
            "models": "AI models that run on your computer", "paid-content": "paid content", "updates": "updates inside Home"}
NO_WALLETCONNECT = {"walletconnect": "WalletConnect"}
BROWSER = ("browser", "browser-engine-adapter", "browser-local-exit")

def left_out_words(left):
    *first, last = left.values()
    return (f"Not in this test version: {', '.join(first)} and {last}. "
            "Online AI models work with a key of your own, in System > Models.")


# The uninstall of a test Home asks whose Home it is again when it holds the lock, and before it changes anything.
# sources.json goes last or stays with the data, so an uninstall that was stopped can run again.
UNINSTALL = (
    ('"components.json", "sources.json", "installation",\n', '"components.json", "installation",\n'),
    ('            raise OSError("an install or update was interrupted; run install.sh again to restore it")\n', """\
            raise OSError("an install or update was interrupted; run install.sh again to restore it")
        if subprocess.run(["bash", "-c", 'test_release_refuse_other_home "$1" "$2"', "whose", str(data_dir), str(binary)], check=False).returncode:
            raise OSError("nothing was removed")
"""),
    ('            remove_tree_keeping_lock(data_dir, lock)\n            entries = []\n', """\
            (install_dir / "elastos").unlink(missing_ok=True)
            for item in data_dir.iterdir():
                if stat.S_ISDIR(os.lstat(item).st_mode):
                    remove_tree_keeping_lock(item, lock)
                elif item.name != "sources.json" and os.path.realpath(item) != str(lock):
                    item.unlink()
            remove_tree_keeping_lock(data_dir, lock)
            entries = []
"""),
    ('                elif os.path.realpath(item) != str(lock):\n                    item.unlink()\n', """\
                elif os.path.realpath(item) != str(lock):
                    item.unlink()
        record = data_dir / "sources.json"
        if lstat(record) is not None:
            import json
            sources = json.loads(record.read_text(encoding="utf-8"))
            sources["sources"][0]["installed_version"] = ""
            partial = data_dir / "sources.json.part"
            partial.write_text(json.dumps(sources), encoding="utf-8")
            partial.chmod(0o600)
            partial.replace(record)
"""))


def module(name, file):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / file)
    loaded = importlib.util.module_from_spec(spec)
    sys.modules[name] = loaded
    spec.loader.exec_module(loaded)
    return loaded


inputs = module("release_platform_input", "release-platform-input.py")
signer = inputs.signer


def official_did():
    return json.loads((SCRIPTS / "update-hop-previous-release.json").read_text())["signer_did"]


def make_key(path):
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600), "w") as output:
        output.write(secrets.token_hex(32))
    print(f"The key of the test releases is in {path}. Keep a copy: without it no test Home can be updated.")


def no_browser_image(path):
    """Four small files in the form of a Browser image of this source. Nothing can start from them."""
    guest = module("guest_inputs", "browser-vm-image-inputs.py")
    said = b"A test release has no Browser.\n"
    info = {"size": len(said), "sha256": signer.sha256(said)}
    receipt = {"schema": "elastos.browser.vm-rootfs-build/v1", "ok": True, "target_platform": "linux-arm64", "recipe_options": None,
               "inputs_sha256": guest.identity(options=None)["sha256"], **info, "kernel": info, "initrd": info,
               "preflight": {"ok": True, "audio_default_ready": True}}
    files = {"rootfs.ext4": said, "vmlinux": said, "initrd": said, "browser-vm-rootfs-manifest.json": signer.json_bytes(receipt)}
    with tarfile.open(path, "x:gz") as archive:
        for name, data in files.items():
            member = tarfile.TarInfo("browser-vm-image/" + name)
            member.size = len(data)
            archive.addfile(member, io.BytesIO(data))
    print(inputs.digest(path))


class Key:
    """Signs through the program that is released, which reads the key itself."""

    def __init__(self, program, path):
        info = os.lstat(path)
        signer.require(path.is_file() and not path.is_symlink() and info.st_uid == os.getuid() and not info.st_mode & 0o077,
                       "the key must be a file that only you can read")
        self.program, self.path = Path(program).resolve(strict=True), path.resolve()
        self.did = self.reply("elastos.release.v1", b"{}")["signer_did"]
        signer.require(self.did != official_did(), "this is the key of the official release; a test release has its own")

    def reply(self, domain, payload):
        with tempfile.TemporaryDirectory() as home:
            result = subprocess.run([str(self.program), "sign-payload", "--domain", domain, "--key", str(self.path)], input=payload,
                                    capture_output=True, env={"HOME": home, "PATH": "/usr/bin:/bin"}, cwd=home, timeout=60, check=False)
        signer.require(result.returncode == 0, "the program did not sign")
        return json.loads(result.stdout)

    def sign(self, domain, payload):
        reply = self.reply(domain, signer.json_bytes(payload))
        signer.require(reply["signer_did"] == self.did, "the key changed while it signed")
        return bytes.fromhex(reply["signature"])


def replace_once(text, old, new):
    signer.require(text.count(old) == 1, f"install.sh changed: {old.splitlines()[0]!r} stands there {text.count(old)} times")
    return text.replace(old, new)


def installer(template, own, did, address, left, sizes):
    """scripts/install.sh with this publisher, this channel, and the parts of Home from the same address."""
    stamps = {"MAINTAINER_DID": did, "PUBLISHER_GATEWAY": address, "HEAD_CID": "", "SOURCE_CONNECT_TICKET": "",
              "PUBLISHER_NODE_ID": "", "IPNS_NAME": ""}
    # Home shows the words of a release only when it finds an update, which needs a server. So the installer says them.
    own = replace_once(own, "__LEFT_OUT__", '"\n    echo "  '.join(textwrap.wrap(left_out_words(left), 88)))
    own = replace_once(own, "__HOME_PARTS_SIZES__", "\n".join(f"{platform} {size}" for platform, size in sizes.items()))
    text = replace_once(template, "# ── Main ──", own + "\n# ── Main ──")
    for name, value in stamps.items():
        signer.require(f"__{name}__" in text, f"install.sh changed: it has no place for {name}")
        text = text.replace(f"__{name}__", value)
    for old, new in (
            ('ALLOWED_CHANNELS=("stable" "canary" "jetson-test")', f'ALLOWED_CHANNELS=("{CHANNEL}")'),
            ('    echo "  stable, canary, jetson-test"\n', f'    echo "  {CHANNEL}"\n'),
            ("INSTALLER_STEPS=5\n", "INSTALLER_STEPS=6\n"),
            ("    INSTALLER_STEPS=4\n", "    INSTALLER_STEPS=5\n"),
            ('show_banner\nstep 1 "Check this computer"\n', 'show_banner\ntest_release_notice\nstep 1 "Check this computer"\n'),
            ('PREVIOUS_VERSION="$(installed_version "$DATA_DIR")"\n',
             'test_release_take_turn\ntest_release_refuse_other_home "$DATA_DIR" "${INSTALL_DIR}/elastos"\nPREVIOUS_VERSION="$(installed_version "$DATA_DIR")"\n'),
            ('    command -v python3 &>/dev/null || die "Required tool not found: python3"\n',
             '    command -v python3 &>/dev/null || die "Required tool not found: python3"\n    test_release_take_turn\n    test_release_refuse_other_home "$data_dir" "$binary"\n'),
            ("    export -f installer_runtime_control\n", "    export -f installer_runtime_control test_release_refuse_other_home json_get die die_exact display_path\n"),
            *UNINSTALL,
            ('    if [[ "$(uname -s)" == Linux ]]; then\n        info "If you turned Browser on,', '    if false; then\n        info "If you turned Browser on,'),
            ('[[ -e "${INSTALL_DIR}/elastos" || -e "${DATA_DIR}/sources.json" ]]', '[[ -e "${INSTALL_DIR}/elastos" ]]'),
            ('"${PG}/artifacts/${PROGRAM_FILE}" \\\n', '"${PG}/${PROGRAM_FILE}" \\\n'),
            ('binary from ${PG}/artifacts/${PROGRAM_FILE}"\n', 'binary from ${PG}/${PROGRAM_FILE}"\n'),
            ("signed web bootstrap, then Carrier-backed updates/setup\n", "a test release: every file comes from one address\n"),
            ("# Runtime setup fetches component metadata over Carrier.\n", "# The parts of Home come in one more file from the same address.\n"),
            ("stamped Carrier source in one", "stamped source in one"),
            ("Runtime setup fetches signed metadata and installs Home over Carrier\n", "Check the parts of Home against the signed list and install Home from them\n"),
            ('step 4 "Install"\n', 'test_release_fetch_parts\nstep 5 "Install"\n'),
            ("# One journaled transaction replaces the Runtime,", "test_release_place_parts\n\n# One journaled transaction replaces the Runtime,"),
            ('    step 5 "Set up Home"\n', '    step 6 "Set up Home"\n'),
            ("        printf '    Browser is available on this computer. To turn it on, run: %s setup --browser\\n' \"$command\"\n", "        :\n"),
            ('"Update" "$NC" "${command} update"\n', '"Update" "$NC" "$(test_release_command)"\n'),
            ('download_program() {\n    require_install_space "$INSTALL_SCRATCH" "$BINARY_SIZE"\n',
             'download_program() {\n    test_release_require_space\n'),
            # Setup starts programs of Home that go on running. They do not keep the turn of this run.
            ('    "$runtime_bin" "${setup_args[@]}" </dev/null || status=$?\n', '    "$runtime_bin" "${setup_args[@]}" </dev/null 9<&- || status=$?\n    exec 9<&-\n'),
            # Setup alone cannot bring a part that is not there: the install command brings all of them.
            (" ElastOS is installed, so you do not need to run the whole install again.", " Your files are as they were."),
            ('warn "Then run: $(runtime_command "$runtime_bin") ${setup_args[*]}"\n', 'warn "Run the install command again: $(rerun_command)"\n')):
        text = replace_once(text, old, new)
    # What the official installer says about its publisher's server is not true here.
    return re.sub(r'(?m)^ *(echo|info|warn) "[^"\n]*(Carrier|DID|aintainer key|release source|that source|UDP port|network|Community|first-party|is the explicit)[^"\n]*"\n', "", text)


def walletconnect_connects(artifacts):
    """A stand-in for the project number is taken when the inputs are built, but nothing connects with it."""
    try:
        with tarfile.open(inputs.regular_file(artifacts, "wallet-walletconnect.tar.gz")) as archive:
            number = json.loads(archive.extractfile("wallet-walletconnect/vendor/connector.json").read(64 * 1024))["project_id"]
        return re.fullmatch(r"[0-9a-f]{32}", number) is not None
    except (OSError, EOFError, ValueError, KeyError, TypeError, AttributeError, tarfile.TarError):
        return False


def lists_without_a_server(manifest, left):
    """The signed list of parts, without what only a server could bring, and with the names of what is left out."""
    manifest = json.loads(json.dumps(manifest))
    gone = {*BROWSER, *manifest["profiles"].pop("browser-host", {}).get("components", [])}
    for profile in manifest["profiles"].values():
        profile["components"] = [name for name in profile["components"] if name not in gone]
    manifest["external"] = {name: row for name, row in manifest["external"].items() if name not in gone and name != "browser-vm-image"}
    manifest.pop("model_catalog", None)
    manifest.pop("collaboration_network", None)
    manifest["left_out"] = [*left]
    return manifest


def rows(manifest, setup):
    for component in manifest["external"].values():
        for entry in (component, component.get("capsule_metadata") or {}):
            for name in (setup, "*"):
                row = entry.get("platforms", {}).get(name)
                if row and row.get("release_path"):
                    yield row


def write_parts(path, artifacts, components, wanted):
    """One tar: the signed list first, then each part under its digest."""
    parts = {}
    for row in wanted:
        parts[row["checksum"].removeprefix("sha256:")] = row["release_path"]

    def plain(member):
        member.uid = member.gid = member.mtime = 0
        member.uname = member.gname = ""
        member.mode = 0o600
        return member
    with tempfile.TemporaryDirectory(dir=path.parent) as folder, tarfile.open(path, "x", format=tarfile.USTAR_FORMAT) as archive:
        listed = Path(folder, "components.json")
        listed.write_bytes(components)
        archive.add(listed, "components.json", filter=plain)
        for digest, name in sorted(parts.items()):
            archive.add(inputs.regular_file(artifacts, name), digest, filter=plain)


def pack(args):
    signer.require(VERSION.fullmatch(args.version), "the version of a test release is X.Y.Z-alpha.N+elacity-test")
    signer.require(ADDRESS.fullmatch(args.address), "the address is https, without a slash at the end")
    key = Key(args.program, args.key)
    output = args.output.resolve()
    signer.require(not output.exists(), "the output exists already")
    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix=".test-release-", dir=output.parent) as folder:
        stage, made = Path(folder, "stage"), Path(folder, "made")
        preview = args.inputs[0].partition("=")[0] if len(args.inputs) == 1 else None
        record = inputs.stage_inputs(args.inputs, args.version, stage, preview)
        artifacts = stage / "artifacts"
        # Nobody asks for a part of this release by its CID, so it names the whole file and needs no store.
        cids = {name: signer.cid_from_hash(info["sha256"]) for name, info in record["files"].items()}
        os.environ["ELASTOS_BUNDLE_CID_BIN"] = str(args.bundle_cid.resolve(strict=True))
        left = LEFT_OUT.copy()
        if args.connections:
            for platform in record["platforms"]:
                if platform in inputs.GLIBC_TARGETS:
                    signer.require(f"elastos-{platform}-glibc" in record["files"],
                                   f"prepare {platform} with --glibc-runtime for the connection test")
            del left["people"]
        if not walletconnect_connects(artifacts):
            left.update(NO_WALLETCONNECT)
        manifest = lists_without_a_server(json.loads(inputs.prepared_components_bytes(stage, record, cids)), left)
        components = (json.dumps(manifest, indent=2) + "\n").encode()
        listed = {"cid": signer.raw_cid(components), "sha256": signer.sha256(components), "size": len(components)}
        made.mkdir()
        sizes = {}
        for platform in record["platforms"]:
            parts = made / f"home-parts-{platform}.tar"
            write_parts(parts, artifacts, components, rows(manifest, inputs.PLATFORMS[platform][0]))
            sizes[platform] = parts.stat().st_size
        text = installer((SCRIPTS / "install.sh").read_text(), (SCRIPTS / "test-release-installer.sh").read_text(), key.did, args.address,
                         left, sizes)
        (made / "install.sh").write_text(text)
        now = int(time.time())
        release = {"schema": "elastos.release/v1", "version": args.version, "channel": CHANNEL, "released_at": now,
                   "source": {name: record["source"][name] for name in ("commit", "tree")}, "prev_release_cid": None,
                   "installer_sha256": signer.sha256(text.encode()), "platforms": {}}

        def program(name):
            info = record["files"][name]
            (artifacts / name).rename(made / name)
            return {"cid": cids[name], "sha256": info["sha256"], "size": info["size"]}

        for platform in record["platforms"]:
            entry = {"components": listed, "binary": program(f"elastos-{platform}")}
            second = f"elastos-{platform}-glibc"
            if second in record["files"]:
                minimum = inputs.glibc_gate().oldest_system(inputs.regular_file(artifacts, second).read_bytes(), platform)
                entry["glibc"] = {"min_version": minimum, "binary": program(second)}
            release["platforms"][platform] = entry
        release["changes"] = [NOTICE, left_out_words(left), *inputs.changelog_changes(args.version.partition("-")[0])]
        signer.check_release_changes(release["changes"])
        records = signer.capsule_record_payloads(manifest, key.did, args.version)
        signed = signer.signed_release_bytes(release, records, key.did, key.sign, signer.agent_app_payloads(manifest, records, key.did))
        signer.require(len(signed) <= signer.MAX_RELEASE_METADATA, "the release list is too large")
        head = {"schema": "elastos.release.head/v1", "version": args.version, "channel": CHANNEL, "updated_at": now,
                "latest_release_cid": signer.unixfs_metadata_cid(signed), "release_sha256": signer.sha256(signed),
                "signer_did": key.did, "prev_head_cid": None}
        (made / "release.json").write_bytes(signed)
        (made / "release-head.json").write_bytes(signer.envelope_bytes("elastos.release.head.v1", head, key.did, key.sign))
        files = sorted(made.iterdir())
        for file in files:
            file.chmod(0o644)
        (made / "SHA256SUMS").write_text("".join(f"{inputs.digest(file)}  {file.name}\n" for file in files))
        made.rename(output)
    for file in sorted(output.iterdir()):
        print(f"{file.stat().st_size / 1e6:9.1f} MB  {file.name}")
    if "walletconnect" in left:
        print("WalletConnect is left out: the inputs hold no real project number.")
    print(f"ElastOS {args.version}, signed by {key.did}, in {time.monotonic() - started:.0f} s")
    print(f"People run: curl -fsSL {args.address}/install.sh | bash")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("key", "no-browser"):
        commands.add_parser(name).add_argument("file", type=Path)
    packing = commands.add_parser("pack")
    packing.add_argument("--connections", action="store_true", help="include People for testing connection modules")
    packing.add_argument("--version", required=True)
    packing.add_argument("--address", required=True)
    for name in ("key", "program", "bundle-cid", "output"):
        packing.add_argument("--" + name, type=Path, required=True)
    packing.add_argument("inputs", nargs="+", metavar="PLATFORM=INPUT")
    args = parser.parse_args()
    try:
        {"key": lambda: make_key(args.file), "no-browser": lambda: no_browser_image(args.file), "pack": lambda: pack(args)}[args.command]()
    except (OSError, ValueError) as error:
        sys.exit(f"test-release: {error}")


if __name__ == "__main__":
    main()
