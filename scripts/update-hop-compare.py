#!/usr/bin/env python3
"""Observe UP-00 with an explicitly approved, prepared fixture. Stdlib only.

  update-hop-harness.sh inspect fixture.json
  update-hop-harness.sh run fixture.json /stable/path/new-receipt-directory
  update-hop-compare.py compare observation.json

The fixture JSON has schema `elastos.update-hop.fixture/v1`, an `approval`
reference, `proof_kind` (`real-runtime` or `harness-self-test`), `root`, `source`
{commit, tree}, `old` and `new` {version, binary_sha256, components_sha256,
source: {commit, tree}},
`channel`, and `ports` {publisher, cli, operator}. All four prepared homes are
root/homes/{publisher,controller,cli,operator}; each installs .local/bin/elastos.
The native data path is HOME/Library/Application Support/elastos on Mac and
HOME/xdg-data/elastos on Linux (Linux is permitted only for harness self-tests).
CLI fixtures use each system's installed default: the Mac path above, and
HOME/.local/share/elastos on Linux, where CLI hops run natively too.
`preserve` maps cli/operator to {identity, chat, draft, library, model_stub}
paths relative to that Home's data directory. Each path must exist and contain
fixture data only. `catalogue` is a data-relative path; `new.catalogue_sha256`
binds the desired catalogue. `publication` supplies SHA-256 values for `head`
and `release`. The publisher has these signed envelopes and native artifacts
under ElastOS/SystemServices/Publisher, plus its authorized fixture identity.

Each Home already has its approved 32-byte identity/device.key. The supplied
old binaries all have the old hash. Both consumers have the old
components and source version. Their source signer matches the publisher DID.
Preparing/signing/installing fixtures belongs to the caller's explicit approval.
This harness neither builds nor signs. It runs one CLI and one operator apply
on separate old fixtures, keeps fixture data, and stops its own process groups.
Existing installed Homes, providers, Namespace and public discovery are outside
this bounded fixture. Use isolated operator-profile fixtures with no providers.
Both component sets have empty `external` maps; external asset replacement is
outside this baseline. Capsule names must be plain names inside the fixture.
Stage, Restart and Undo remain unsupported. A model stub proves bytes only.

CLI CI fixtures use the same schema with mode `cli-install-update`. A package
has fixture.json, manifest.json and payload/. fixture.json supplies `root` and
`immutable` {reference, manifest: "manifest.json", sha256}. --root relocates
only this mode. ELASTOS_CI_FIXTURE_MANIFEST_SHA256 independently pins the
downloaded manifest. fixture.json's reference matches the pinned manifest's
preexisting public snapshot reference. ELASTOS_CI_FIXTURE_REFERENCE records
the separate outer github-actions:<owner/repository>:<artifact-id> retrieval
identity; an artifact ID is assigned after the immutable package is uploaded.
The manifest supplies schema, mode, reference, approval, proof_kind, source
{commit,tree}, channel, signer_did, platform, installer (a payload path), old
and new {version,source:{commit,tree}}, and files mapping every payload-relative
path (including the `payload/` prefix) to {bytes,sha256,mode,cid?}. The inventory
is closed: each payload file occurs once and symlinks/hard links are refused.

`proof_scope` defaults to production-positive: `publications` has old/new and
both selectors have empty refusals. The independently pinned operator package
owns real M1/M2 acceptance. CI generates a separate `ci-rehearsal` package with
old/new and wrong-signer-head, wrong-signer-release, tampered-binary, wrong-platform
and wrong-version. It also publishes unknown-kind: new's components plus one
external component of a kind no Runtime knows, signed with the approved key over
the release after new (#89). Only an installed Home receives it, after
https://publisher.invalid is added to its gateways; `update` must refuse it as
InstallerRequired, print `curl -fsSL '<https gateway>/install.sh' | bash` and
leave the Home unchanged. Each maps head, release, receipt, binary, components and
catalogue to inventoried paths. Receipt bytes contain last_head_cid and
last_release_cid. Metadata CIDs and signed envelope digests bind exact bytes.
Old is the newest published release, pinned by release CID, SHA-256 and head CID
in update-hop-previous-release.json (pin-previous-release moves the pin after a
publish). On Mac, fetch-previous-release fetches its signed bytes into a SHA-256
cache. The seed's HTTP route does not serve every Linux artifact, so on Linux
install-previous-release installs a disposable Home with the published
install.sh, rolls it back to the pinned head over Carrier and copies the same
layout out of it; releases build capsule archives reproducibly, so rebuilt
archives are checked against their signed hashes.
update-hop-oldest-release.json pins the oldest release that still updates in
System (pin-oldest-release sets it to the previous pin, with the component kinds
its signed releases ship). check-oldest-start, in the source gate, refuses a
checkout whose components that release's updater cannot read or install; when
both pins name one release the journey below runs that start in full.
Old keeps that release's Runtime, Home support and source installer; CI
republishes them under one disposable key, so this proves the published code and
data layout, not the maintainer key. build.rs compiles this source twice: as new,
the release after old, and as next, the release after new; the build receipt
binds sources, version environments, command and the binary hashes. Update refusals claim
next's version and are offered to an installed new release, so this source's
update code refuses them. Through the pages, old's System installs new although its
support changed (#246) and Home reconnects on it; new's System refuses a tampered
offer, shows the install command for a release with an unknown component kind (#89)
and applies next. After a plain update to old is refused, explicit Undo restores
new from next. There v3's own protections are checked with the installed commands: an app
from an unknown publisher and a changed app are refused, the signed app is staged and
runs, the Home keeps its identity, and a crashed update to next keeps all of it. An
explicit rollback to old is refused because old has no signed
capsule records. A second rollback to an unsigned copy of old fails the signer
check. The running Home and its installed files stay unchanged.
check-result is the CI verdict on result.json. It catches broken runs and mixed-up
records, not evidence written to deceive.
`selectors` uses m1-install/old and m2-discovery/new with the same refusal list.

`holder.files` maps Home-relative destinations to inventoried public payload
paths, including .local/bin/elastos, native components.json, bin/ipfs-provider,
bin/kubo and complete public CID storage under ipfs-repo/. Config and private
Kubo identity material are excluded; fixed `kubo init --profile=test` creates
the disposable repository before public blocks are copied.
`holder.content` maps each served CID to its exact inventoried payload path.
The holder starts through the fixed gateway command. One writer copies each
approved publication to the existing Publisher paths while it is stopped.
`consumer.files` maps data-relative paths to inventoried preservation/support
files. `preserve` has nonempty config, data and support lists of data-relative
paths. Additional named groups are permitted. CI also preserves its generated
identity. Package mappings refuse private identity keys.
Consumer host-process.lock is Runtime coordination, with exact offline upgrade
metadata and released ownership checked after commands and in snapshots. M2 apply
binds its recorded PID to the owned command; user data and support remain separate.
The operator owns real release signing and publication. Native Mac and Linux CI
create and remove disposable signing keys through generate-ci-hop, using
Runtime's sign-payload command and offline Kubo content from the source-home build.
Each scope has its own frozen installer, holder, consumers and receipt.
Generated native CI packages pin the qualified localhost provider and complete
source Home bytes through fixture archive and native artifact descriptors. Setup
proves downloads from the isolated fixture publisher. Production release archives,
model inference and manual UX remain with their separate acceptance gates.
Qualified localhost capsule metadata retains its original archive checksum,
size and extraction paths. Its admitted archive and complete extracted file
inventory join the setup closure when that source descriptor requires them.
Generation requires that original archive through --localhost-metadata.
Successful M1 and refusal-seed installs run installed default setup over Carrier
before their installed metadata and support are checked. The fixture packages
the qualified source Home and native executables; setup must produce those exact
bytes before preservation sentinels are copied. A separate M1 Home starts
through `home --browser` and its signed retained controller. The observer checks
its live gateway generation, private attach, served Home bytes and owned shutdown.
This initial-start proof keeps the offline CLI snapshots and refusal checks intact.
Frozen installer defaults pin signer_did and leave
HEAD_CID blank. Atomic runtime ticket/node overrides select the local holder.
Run performs both selectors, retains private split output and data, and checks
all owned process groups and verified holder/consumer executable roots during
cleanup. Self-tests prove the observer only; installed proof needs real-runtime.

Set ELASTOS_UPDATE_HOP_TARGET_VERSION across the job or pass the same
--target-version to build-ci-hop, generate-ci-hop, inspect, run and check-result.
System applies the release after that target. The default advances one version per hop.

For an approved local Mac or Linux rehearsal, pass
--local-rehearsal local-rehearsal:<40-character-source-commit>:<fixture-name>
to build-ci-hop, generate-ci-hop, inspect and run. This selector requires the
clean source of this harness, absent CI/GITHUB_ACTIONS authority and an empty
artifact retrieval reference. Build and fixture receipts bind the same local
scope and reference. Local results keep command details in private split logs;
the safe result reports the failed step and exit code. The full install, Home,
Carrier update and refusal journey uses the same frozen support gates as CI.
A local result never passes for CI's own: check-result refuses it there and names
its scope everywhere else.

--never-ready adds one signed release whose program is this source with one planted
line: its Home starts and never becomes ready. build-ci-hop builds it from a copy of
the committed source, never from this checkout, and records it as planted. System offers
it after Undo and the owner approves it. Nobody stops it: Home itself must return to the
release before, with the same account and data, and System must say so.
"""

import argparse
import base64
import contextlib
import datetime
import errno
import ctypes
import fcntl
import gzip
import hashlib
import http.client
import http.server
import io
import json
import os
from pathlib import Path
import platform
import pwd
import re
import runpy
import secrets
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import traceback
import typing
import urllib.error
import urllib.request
import urllib.parse
import zlib
from types import SimpleNamespace


def fixture_records_module():
    import importlib.util
    spec = importlib.util.spec_from_file_location("release_fixture_records", Path(__file__).with_name("release-fixture-records.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def digest(path):
    h = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def json_digest(path):
    return hashlib.sha256(json.dumps(read(path), sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def read(path):
    return json.loads(Path(path).read_text())


def write(path, value):
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def need(condition, message):
    if not condition:
        raise ValueError(message)


def run_exit(result, passed):
    if passed:
        return 0
    reasons = [result.get("failure") or result.get("prerequisite_failure")]
    reasons.extend(result.get("cleanup", {}).get("errors", []))
    for role, entry in result.get("paths", {}).items():
        if entry.get("status") != "passed":
            reasons.append(role + ": " + str(entry.get("reason", "checks failed")))
    reason = next((reason for reason in reasons if reason), "update hop checks failed")
    print("update hop failed: " + " ".join(str(reason).split()), file=sys.stderr)
    return 1


def inside(root, relative):
    path = root / relative
    need(not Path(relative).is_absolute(), "fixture paths must be relative")
    need(path.resolve().is_relative_to(root.resolve()), "path escapes fixture root")
    need(not any(p.is_symlink() for p in [path, *path.parents]), "fixture path uses a symlink")
    return path


def home(config, role):
    return inside(Path(config["root"]), "homes/" + role)


def data(config, role):
    suffix = "Library/Application Support/elastos" if sys.platform == "darwin" else "xdg-data/elastos"
    return inside(home(config, role), suffix)


def binary(config, role):
    return inside(home(config, role), ".local/bin/elastos")


def environment(config, role):
    # A small environment prevents ambient relay, provider and source overrides.
    return {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "HOME": str(home(config, role)), "XDG_DATA_HOME": str(home(config, role) / "xdg-data"),
            "ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_QUIET_RUNTIME_NOTICES": "1"}


def source(config, role):
    value = read(data(config, role) / "sources.json")
    return next(s for s in value["sources"] if s["name"] == value["default_source"])


def files(path):
    if not path.exists():
        return None
    paths = [path] if path.is_file() else sorted(path.rglob("*"))
    need(all(not p.is_symlink() for p in paths), "snapshot contains a symlink")
    found = {}
    for p in paths:
        name = str(p.relative_to(path)) if p != path else "."
        try:
            if p.is_file():
                found[name] = digest(p)
        except FileNotFoundError:
            # Nothing may change what a snapshot reads. Which file it was tells who does.
            raise ValueError("snapshot lost a file while it read it: " + name) from None
    return found


def fixture_components(path):
    manifest = read(path)
    need(manifest.get("external") == {}, "bounded fixture requires an empty external component map")
    need(all(re.fullmatch(r"[a-zA-Z0-9_-]+", name) for name in manifest.get("capsules", {})), "capsule name escapes the fixture cache")


def lock_state(path):
    if not path.exists():
        return "absent"
    with path.open("rb") as stream:
        try:
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return "held"
        fcntl.flock(stream, fcntl.LOCK_UN)
    return "released"


def health(port):
    try:
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(f"http://127.0.0.1:{port}/healthz", timeout=1) as response:
            return response.status == 200
    except (OSError, ValueError):
        return False


def operator_response_lost(output, host_exit):
    return host_exit == 75 and (
        "operator peer returned an empty response" in output
        or bool(re.search(r"Error: connection lost\s+Caused by:\s+timed out", output)))


def update_evidence(config, before, after, host_text, command_text):
    expected_hash = config["new"]["binary_sha256"]
    replaced = after["binary_sha256"] == expected_hash and before["binary_sha256"] != expected_hash
    install_line = (r"^[ \t]*Installing " + re.escape(config["old"]["version"])
                    + " → " + re.escape(config["new"]["version"]) + r"\.\.\.[ \t]*$")
    cache_line = (r"^[ \t]*(?:Capsule cache unchanged|(?:Cleared [1-9][0-9]* changed|(?:Updated|Removed) [1-9][0-9]*) cached capsule\(s\): "
                  r"[a-zA-Z0-9_-]+(?:, [a-zA-Z0-9_-]+)*)[ \t]*$")
    return {
        "attempted": replaced or bool(re.search(install_line, host_text + "\n" + command_text, re.M)),
        "cache_stage_observed": bool(re.search(cache_line, host_text, re.M)),
        "operator_response_lost": operator_response_lost(command_text, after["host_exit"]),
    }


def inspect(config):
    if config.get("mode") == "cli-install-update":
        return cli_inspect(config)
    need(config.get("mode", "comparison") == "comparison", "unknown fixture mode")
    need(config["schema"] == "elastos.update-hop.fixture/v1", "unknown fixture schema")
    need(config["approval"].strip(), "exact fixture approval reference required")
    need(config["proof_kind"] in ("real-runtime", "harness-self-test"), "unknown proof kind")
    need(sys.platform == "darwin" or config["proof_kind"] == "harness-self-test", "real UP-00 proof targets native Mac")
    root = Path(config["root"])
    need(root.is_absolute() and root.is_dir(), "prepared stable fixture root required")
    need(not any(part in ("tmp", "private", "target") for part in root.parts), "use a stable task-owned fixture root")
    need(root.resolve() == root, "fixture root must use its physical path")
    need(config["old"]["version"] != config["new"]["version"], "same-version input cannot test an update hop")
    need(config["old"]["binary_sha256"] != config["new"]["binary_sha256"], "update requires different binaries")
    for binding in (config["source"], config["old"]["source"], config["new"]["source"]):
        for stamp in (binding["commit"], binding["tree"]):
            need(re.fullmatch(r"[0-9a-f]{40}", stamp), "exact source commit/tree required")
    ports = list(config["ports"].values())
    need(len(set(ports)) == 3 and all(isinstance(p, int) and 1024 <= p <= 65535 for p in ports), "three distinct unprivileged ports required")
    for role in ("publisher", "controller", "cli", "operator"):
        need(digest(binary(config, role)) == config["old"]["binary_sha256"], role + " old binary differs")
        need((data(config, role) / "identity/device.key").stat().st_size == 32, role + " prepared fixture identity required")
        if (data(config, role) / "components.json").exists():
            fixture_components(data(config, role) / "components.json")
        need(lock_state(data(config, role) / "host-process.lock") != "held", role + " already has a host")
        # Prepared operator fixtures keep providers and remote peers out of scope.
        for name in ("collaboration-network-v1.json", "operator-control.json"):
            path = data(config, role) / name
            need(not path.exists(), role + " fixture must start without " + name)
        need(not files(data(config, role) / "bin"), role + " fixture has installed provider binaries")
        need(not any(p.is_symlink() for p in home(config, role).rglob("*")), role + " fixture contains a symlink")
        need(all(p.stat().st_nlink == 1 for p in home(config, role).rglob("*") if p.is_file()), role + " fixture contains a shared hard link")
    for role in ("cli", "operator"):
        need(digest(data(config, role) / "components.json") == config["old"]["components_sha256"], role + " components differ")
        stored = source(config, role)
        need(len(read(data(config, role) / "sources.json")["sources"]) == 1, "fixture must have one local source")
        need(stored["installed_version"] == config["old"]["version"], role + " source is not the older state")
        need(stored["install_path"] == str(binary(config, role)), role + " install path escapes its fixture")
        need(stored["channel"] == config["channel"] and config["channel"] != "stable", "use one explicit test channel")
        need(not stored.get("gateways"), "fixture source must use only its local publisher")
        need(set(config["preserve"][role]) == {"identity", "chat", "draft", "library", "model_stub"}, "all preservation fixtures required")
        need(config["preserve"][role]["identity"] == "identity/device.key", "preserve the canonical fixture identity")
        for relative in config["preserve"][role].values():
            need(bool(files(inside(data(config, role), relative))), "preservation fixture is empty or absent")
        need(bool(files(inside(data(config, role), config["catalogue"]))), "catalogue fixture required")
    publisher = data(config, "publisher") / "ElastOS/SystemServices/Publisher"
    arch = "aarch64" if platform.machine() == "arm64" else "x86_64"
    release_platform = arch + "-darwin"
    paths = {"head": publisher / "release-head.json", "release": publisher / "release.json",
             "binary": publisher / "artifacts" / ("elastos-" + release_platform),
             "components": publisher / "artifacts" / ("components-" + release_platform + ".json")}
    for key, path in paths.items():
        inside(root, str(path.relative_to(root)))
        expected = config["publication"][key] if key in ("head", "release") else config["new"][key + "_sha256"]
        need(digest(path) == expected, "publication " + key + " differs")
    fixture_components(paths["components"])
    disk = shutil.disk_usage(root)
    growth = 2 * sum(paths[key].stat().st_size for key in ("binary", "components"))
    need(disk.free >= growth, "two update copies need more free disk space than the volume has")
    head, release = read(paths["head"]), read(paths["release"])
    for envelope in (head, release):
        need(envelope["payload"]["version"] == config["new"]["version"], "publication version differs")
        need(envelope["payload"]["channel"] == config["channel"], "publication channel differs")
    need(head["payload"]["release_sha256"] == digest(paths["release"]), "head envelope binding differs")
    for key in ("binary", "components"):
        need(release["payload"]["platforms"][release_platform][key]["sha256"] == digest(paths[key]), "release artifact binding differs")
    for role in ("cli", "operator"):
        need(source(config, role)["publisher_dids"] == [head["signer_did"]], "fixture signer differs")
    artifacts = {key: {"sha256": digest(path), "bytes": path.stat().st_size} for key, path in paths.items()}
    artifacts["components"]["semantic_sha256"] = json_digest(paths["components"])
    return artifacts


def snapshot(config, role, process, version):
    directory = data(config, role)
    try:
        installed_version = source(config, role)["installed_version"]
    except (OSError, ValueError, KeyError, StopIteration):
        installed_version = None
    return {"binary_sha256": digest(binary(config, role)) if binary(config, role).is_file() else None,
            "components_sha256": digest(directory / "components.json") if (directory / "components.json").is_file() else None,
            "components_semantic_sha256": json_digest(directory / "components.json") if (directory / "components.json").is_file() else None,
            "binary_version": version,
            "catalogue": files(inside(directory, config["catalogue"])),
            "preserved": {key: files(inside(directory, relative)) for key, relative in config["preserve"][role].items()},
            "installed_version": installed_version,
            "host_exit": process.poll(), "healthy": health(config["ports"][role]),
            "host_lock": lock_state(directory / "host-process.lock")}


def compare(observation):
    checks = {}
    def check(name, passed, reason):
        checks[name] = {"status": "passed" if passed else "failed", "reason": reason}
    before, after, new = (observation[k] for k in ("before", "after", "new"))
    check("actual_version_change_attempt", before["installed_version"] != new["version"] and observation["attempted"], "apply must target a different declared version")
    check("apply_command", observation["apply_exit"] == 0, "exit=" + str(observation["apply_exit"]))
    for key in ("binary_sha256", "components_sha256"):
        check(key, after[key] == new[key], "installed hash compared with the supplied new artifact")
    if after.get("components_semantic_sha256") and observation.get("new_components_semantic_sha256"):
        check("components_content", after["components_semantic_sha256"] == observation["new_components_semantic_sha256"], "installed component JSON compared with the verified new artifact")
    else:
        checks["components_content"] = {"status": "unavailable", "reason": "older observation lacks the component content digest; derive it separately from retained files"}
    check("source_version", after["installed_version"] == new["version"], "sources.json must record the new version")
    check("binary_version", after["binary_version"] == "elastos " + new["version"], "exact --version output compared with the supplied version")
    check("catalogue", after["catalogue"] == {".": new["catalogue_sha256"]}, "installed catalogue compared with the supplied new catalogue hash")
    for key, value in before["preserved"].items():
        check("preserve_" + key, bool(value) and value == after["preserved"][key], "before/after fixture file hashes; model stub is preservation only")
    check("host_survival", after["host_exit"] is None, "host exit=" + str(after["host_exit"]))
    check("health", after["healthy"], "HTTP /healthz after the observation window")
    check("host_lock", after["host_lock"] == ("held" if after["host_exit"] is None else "released"), "observed lock=" + after["host_lock"])
    if observation["role"] == "operator":
        reproduced = (checks["actual_version_change_attempt"]["status"] == "passed"
                      and after["host_exit"] == 75 and after["binary_sha256"] == new["binary_sha256"]
                      and checks["components_content"]["status"] == "passed"
                      and after["binary_version"] == "elastos " + new["version"]
                      and after["installed_version"] == before["installed_version"]
                      and observation.get("cache_stage_observed") and observation.get("operator_response_lost")
                      and observation["apply_exit"] != 0)
        if reproduced:
            checks["G6"] = {"status": "failed", "reason": "host exited 75 after verified replacement and the cache stage, before sources.json advanced; the operator lost its response; the wait boundary has no direct log marker"}
        elif checks["apply_command"]["status"] == "passed" and checks["source_version"]["status"] == "passed":
            checks["G6"] = {"status": "passed", "reason": "operator apply completed and saved the new source version in this run"}
        else:
            checks["G6"] = {"status": "unavailable", "reason": "this failure does not establish or reject the specific self-update exit hypothesis"}
    else:
        checks["G6"] = {"status": "unavailable", "reason": "G6 concerns the operator apply path"}
    for name in ("stage", "restart", "undo"):
        checks[name] = {"status": "unavailable", "reason": "unsupported by the current updater; harness performs no substitute operation"}
    checks["external_assets"] = {"status": "unavailable", "reason": "bounded fixture has an empty external component map"}
    return checks


def unavailable_path(reason):
    names = ("actual_version_change_attempt", "apply_command", "binary_sha256", "components_sha256",
             "components_content", "source_version", "binary_version", "catalogue", "preserve_identity", "preserve_chat",
             "preserve_draft", "preserve_library", "preserve_model_stub", "host_survival", "health",
             "host_lock", "G6", "stage", "restart", "undo", "external_assets")
    return {"status": "unavailable", "reason": reason,
            "checks": {name: {"status": "unavailable", "reason": reason} for name in names}}


def run(config, output):
    if config.get("mode") == "cli-install-update":
        return cli_run(config, output)
    artifacts = inspect(config)
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    processes = []
    result = {"schema": "elastos.update-hop.result/v1", "proof_kind": config["proof_kind"],
              "source": config["source"], "old": config["old"], "new": config["new"],
              "approval": config["approval"], "artifacts": artifacts,
              "started_at": datetime.datetime.now(datetime.timezone.utc).isoformat(), "paths": {}}

    def spawn(role, args, label):
        with (output / (label + ".log")).open("wb") as log:  # the program keeps its own
            proc = subprocess.Popen([str(binary(config, role)), *args], env=environment(config, role),
                                    cwd=home(config, role), stdout=log, stderr=subprocess.STDOUT,
                                    stdin=subprocess.DEVNULL, start_new_session=True)
        processes.append(proc)
        return proc

    def command(role, args, label, timeout=30):
        proc = spawn(role, args, label)
        try:
            return proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
            return 124

    def local_info(role):
        label = role + "-info"
        need(command(role, ["node", "info", "--json"], label) == 0, label + " failed")
        return read(output / (label + ".log"))

    def info(role):
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(f"http://127.0.0.1:{config['ports'][role]}/.well-known/elastos/carrier-bootstrap.json?role=publisher", timeout=3) as response:
            bootstrap = json.load(response)
        need(bootstrap.get("schema") == "elastos.carrier.bootstrap/v1", role + " Carrier bootstrap unavailable")
        return {"did": bootstrap["did"], "connect_ticket": bootstrap["ticket"]}

    def observe(role, host, label):
        version = "unavailable"
        try:
            if command(role, ["--version"], label, timeout=5) == 0:
                version = (output / (label + ".log")).read_text().strip()
        except OSError as error:
            version = "execution failed: " + str(error)
        return snapshot(config, role, host, version)

    def start(role):
        port = config["ports"][role]
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", port))
        proc = spawn(role, ["gateway", "--addr", f"127.0.0.1:{port}", "--cache-dir", str(home(config, role) / "gateway-cache")], role + "-host")
        deadline = time.monotonic() + 30
        while proc.poll() is None and time.monotonic() < deadline:
            if health(port) and lock_state(data(config, role) / "host-process.lock") == "held":
                return proc
            time.sleep(0.2)
        raise ValueError(role + " host failed readiness")

    try:
        start("publisher")
        publisher = info("publisher")
        need(publisher.get("connect_ticket"), "local publisher ticket unavailable")
        for role in ("cli", "operator"):
            stage = "fixture preparation"
            entry = result["paths"][role] = unavailable_path("path has not reached apply")
            entry["stage"] = stage
            try:
                path = data(config, role) / "sources.json"
                stored = read(path)
                selected = next(s for s in stored["sources"] if s["name"] == stored["default_source"])
                need(selected["publisher_dids"] == [publisher["did"]], "local publisher identity differs from signed fixture")
                selected.update(connect_ticket=publisher["connect_ticket"], publisher_node_id="", discovery_uri="", ipns_name="")
                write(path, stored)
                if role == "operator":
                    # Read fixture identity before its gateway can hold the lock.
                    target_did = local_info(role)["did"]
                    need(isinstance(target_did, str) and target_did, "operator fixture identity unavailable")
                host = start(role)
                if role == "operator":
                    controller, target = local_info("controller"), info(role)
                    need(target["did"] == target_did, "operator target identity differs from its gateway bootstrap")
                    need(target.get("connect_ticket"), "operator target ticket unavailable")
                    need(command(role, ["node", "peer", "add", "--did", controller["did"], "--allow", "status.read", "--allow", "update.check", "--allow", "update.apply"], "target-peer") == 0, "target peer admission failed")
                    need(command("controller", ["node", "peer", "add", "--did", target["did"], "--ticket", target["connect_ticket"]], "controller-peer") == 0, "controller peer admission failed")
                    actor, args = "controller", ["node", "update", "--peer", target["did"], "--apply", "--yes", "--json"]
                else:
                    actor, args = role, ["update"]
                before = observe(role, host, role + "-version-before")
                need(before["binary_version"] == "elastos " + config["old"]["version"], "old binary version differs")
                stage = "apply"
                exit_code = command(actor, args, role + "-apply", timeout=60)
                # Current host watch polls each second; migration waits at most 15 s.
                time.sleep(2)
                after = observe(role, host, role + "-version-after")
                host_text = (output / (role + "-host.log")).read_text(errors="replace")
                command_text = (output / (role + "-apply.log")).read_text(errors="replace")
                apply_text = host_text + "\n" + command_text
                observation = {"role": role, "new": config["new"], "before": before, "after": after,
                               "new_components_semantic_sha256": artifacts["components"]["semantic_sha256"],
                               "apply_exit": exit_code,
                               **update_evidence(config, before, after, host_text, command_text)}
                write(output / (role + "-observation.json"), observation)
                checks = compare(observation)
                stages = ["Installing ", "Downloading binary", "Downloading ElastOS for", "Binary verified", "Downloading components", "Downloading the update file list",
                          "Components verified", "Installed binary:", "Installed binary verified",
                          "Installed components:", "support assets", "Capsule cache", "Principal-root readiness:",
                          "installed successfully!"]
                observed = [s for s in stages if s in apply_text]
                entry.pop("reason", None)
                entry.update(status="failed" if any(c["status"] == "failed" for c in checks.values()) else "passed", checks=checks,
                             stage="observation", apply_exit=exit_code,
                             last_update_stage=observed[-1] if observed else "see private apply log",
                             apply_log_sha256=digest(output / (role + "-apply.log")))
            except (OSError, ValueError, KeyError, StopIteration) as error:
                entry.update(unavailable_path(str(error)), stage=stage)
    except (OSError, ValueError, KeyError, StopIteration, KeyboardInterrupt) as error:
        result["prerequisite_failure"] = str(error)
    finally:
        cleanup, cleanup_errors = [], []
        for proc in reversed(processes):
            proc.poll()  # Reap dead group leaders before signalling on macOS.
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except (ProcessLookupError, PermissionError):  # nothing that runs is left of the group
                pass
            except OSError as error:
                cleanup_errors.append(str(error))
        time.sleep(0.2)
        for proc in reversed(processes):
            proc.poll()
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):  # nothing that runs is left of the group
                pass
            except OSError as error:
                cleanup_errors.append(str(error))
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                cleanup_errors.append("process survived cleanup: " + str(proc.pid))
            cleanup.append({"pid": proc.pid, "exit": proc.returncode})
        result["cleanup"] = {"owned_processes": cleanup, "errors": cleanup_errors, "fixtures": "retained for inspection; no fixture deletion or reset",
                             "locks": {r: lock_state(data(config, r) / "host-process.lock") for r in ("publisher", "cli", "operator")},
                             "health": {r: health(config["ports"][r]) for r in ("publisher", "cli", "operator")}}
        if "held" in result["cleanup"]["locks"].values() or any(result["cleanup"]["health"].values()):
            cleanup_errors.append("fixture still has an active host lock or health endpoint")
        for role in ("cli", "operator"):
            result["paths"].setdefault(role, unavailable_path("prerequisite failed before this path"))
        write(output / "result.json", result)
    print(str(output / "result.json"))
    return run_exit(result, not cleanup_errors and all(p["status"] == "passed" for p in result["paths"].values()))


CLI_MODE = "cli-install-update"
CLI_APPROVAL = "https://github.com/Elacity/elastos-runtime/issues/89#issuecomment-5972959202"
CLI_BUILT_BY = "the build step of the v3 acceptance tests"
# Without the names of its functions, as release_build_settings in publish-release.sh has it: with them the program is larger
# than the updaters that people have take. Only the last link gets this, so nothing that was compiled before is built again.
CLI_BUILD_COMMAND = ["cargo", "rustc", "--locked", "--release", "-p", "elastos-server", "--bin", "elastos", "--", "-C", "strip=symbols"]
CLI_UPDATER_FILE_LIMIT = 200 * 1024 * 1024


def cli_build_commands(release_platform):
    """The two ways this source's program is built: for this machine, and on Linux for the target that a release ships."""
    arch, system = release_platform.split("-")
    return [CLI_BUILD_COMMAND] + ([[*CLI_BUILD_COMMAND[:4], "--target", arch + "-unknown-linux-musl", *CLI_BUILD_COMMAND[4:]]]
                                  if system == "linux" else [])
CLI_REFUSALS = ("wrong-signer-head", "wrong-signer-release", "tampered-binary", "wrong-platform", "wrong-version")
# A signed release whose components name a kind this Runtime does not know needs the
# publisher's install command (#89); it is offered only to an installed Home.
CLI_INSTALLER_CASE = "unknown-kind"
# The default Ubuntu/Jetson account: umask 002 and group-writable ~/.local, bin and share (#368).
CLI_UBUNTU_CASE = "ubuntu-umask-002"
# A signed release whose Home starts and never becomes ready (--never-ready). The fault is one
# planted line in the test's own copy of the source; the product has no switch for it.
CLI_NEVER_READY = "never-ready"
CLI_NEVER_READY_PLANT = ("elastos/crates/elastos-server/src/gateway_entry.rs",
                         "    open_home(\n        no_open,\n        elastos_server::update_controller::BROWSER_HOME_PORT,\n",
                         "    eprintln!(\"PLANTED TEST FAULT: this Home never becomes ready.\");\n"
                         "    std::future::pending::<()>().await;\n")

# Set to "old" when another journey with the same programs has tried this source's own updater on the broken release: then
# only the old release's meets it, and the four minutes of the second time are saved. GitHub's update job never sets it.
CLI_BROKEN_ONCE_ENV = "ELASTOS_UPDATE_HOP_NEVER_READY"


def cli_meets_never_ready():
    return ("old",) if os.environ.get(CLI_BROKEN_ONCE_ENV) == "old" else ("old", "new")


def cli_never_ready_status(version):
    """What the updater of this version says once the release before is back. 2.1 has other words than 2.0.2."""
    what = "updated Home" if cli_version_order(version) > cli_version_order("2.0.2") else "update"
    return "The " + what + " could not start. Your previous release is ready. Check the update again."


CLI_FUTURE_COMPONENT, CLI_FUTURE_KIND = "update-hop-future", "update-hop-future-kind"
# install_command() names only an https gateway; .invalid never resolves, so it adds no request.
CLI_INSTALL_GATEWAY = "https://publisher.invalid"
# What `elastos update` and System both show for it, never "not valid".
CLI_INSTALL_COMMAND = "Run this once: curl -fsSL '" + CLI_INSTALL_GATEWAY + "/install.sh' | bash"
CLI_PHASES = ("old", "new", *CLI_REFUSALS, CLI_INSTALLER_CASE)
# A cross-version fixture also publishes the release after new, which new's System applies.
CLI_SYSTEM_PHASE = "next"
CLI_UNSIGNED_ROLLBACK = "unsigned-rollback"
CLI_UNSIGNED_REFUSAL = "Missing signer_did in envelope"
CLI_DATA = "Library/Application Support/elastos" if sys.platform == "darwin" else ".local/share/elastos"
# `home --browser` opens Home with `open` on Mac and `xdg-open` on Linux; the fixture's no-op replaces it.
CLI_OPENER = "fixture-tools/" + ("open" if sys.platform == "darwin" else "xdg-open")
CLI_PLATFORMS = ("aarch64-darwin", "x86_64-darwin", "aarch64-linux", "x86_64-linux")
# Runtime setup's platform_aliases: a component descriptor may use either spelling.
CLI_PLATFORM_ALIASES = {"x86_64-linux": ("linux-amd64",), "aarch64-linux": ("linux-arm64",),
                        "linux-amd64": ("x86_64-linux",), "linux-arm64": ("aarch64-linux",),
                        "aarch64-darwin": ("darwin-arm64",), "darwin-arm64": ("aarch64-darwin",)}
CLI_PUBLISHER = "ElastOS/SystemServices/Publisher"
CLI_INSTALLED_METADATA = ("installation/release-head.json", "installation/release.json")
# Physical bundles from the pinned macos-15 arm64 inventory below; 16.0 resolves to Xcode_16.app.
CI_XCODE_APPS = tuple("Xcode_" + version + ".app" for version in
                      ("26.3", "26.2", "26.1.1", "26.0.1", "16.4", "16.3", "16.2", "16.1", "16"))


def cli_host_platform():
    """This host's release platform, such as aarch64-darwin or x86_64-linux."""
    arch = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64", "amd64": "x86_64"}.get(platform.machine().lower())
    need(arch is not None and sys.platform in ("darwin", "linux"), "native Mac or Linux host required")
    return arch + ("-darwin" if sys.platform == "darwin" else "-linux")


def cli_component_platform(release_platform):
    """components.json names a release platform system-first: x86_64-linux is linux-amd64."""
    need(release_platform in CLI_PLATFORMS, "unknown release platform")
    arch, system = release_platform.split("-")
    return system + ("-arm64" if arch == "aarch64" else "-amd64")


def cli_other_architecture(release_platform):
    """The same system's other release platform, which a wrong-platform offer names."""
    arch, system = release_platform.split("-")
    return ("x86_64" if arch == "aarch64" else "aarch64") + "-" + system


def cli_path(root, relative):
    need(isinstance(relative, str) and relative and str(Path(relative)) == relative
         and all(part not in (".", "..") for part in Path(relative).parts), "noncanonical fixture path")
    return inside(root, relative)


def cli_json(path):
    def unique(pairs):
        value = {}
        for key, item in pairs:
            need(key not in value, "duplicate fixture JSON field")
            value[key] = item
        return value
    return json.loads(path.read_text(), object_pairs_hook=unique)


# On a machine that other tests share: a temporary folder for this journey alone, where nobody else cleans up.
CLI_OWN_TEMP = os.environ.get("ELASTOS_UPDATE_HOP_TMPDIR")


def cli_environment(home_path):
    # Fixture Homes never join a Community network a release pins; setup and update skip it.
    return {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(home_path),
            "ELASTOS_CARRIER_NETWORK": "direct", "ELASTOS_QUIET_RUNTIME_NOTICES": "1",
            "ELASTOS_COLLABORATION_STARTUP_MODE": "isolated", **({"TMPDIR": CLI_OWN_TEMP} if CLI_OWN_TEMP else {})}


def cli_installer_metadata(installer, env):
    # The stamped defaults live inside the executable guard; sourcing skips it.
    # Read the two literal defaults without running any installer action.
    text = installer.read_text()
    values = []
    for variable in ("MAINTAINER_DID", "HEAD_CID"):
        need("ELASTOS_" + variable not in env, "fixture trust override is unavailable")
        matches = re.findall(r'^' + variable + r'="\$\{ELASTOS_' + variable +
                             r':-([^$\\"\r\n}]*)\}"$', text, re.M)
        need(len(matches) == 1, "frozen installer literal trust default unavailable")
        value = matches[0]
        values.append("" if value == "__" + variable + "__" else value)
    return values


def cli_signature(installer, envelope, domain, signer, env):
    command = 'source "$1"; verify_signature "$2" "$3" "$4"'
    proc = subprocess.run(["/bin/bash", "-c", command, "fixture", str(installer),
                           str(envelope), domain, signer], env=env, capture_output=True,
                          timeout=15, check=False)
    need(proc.returncode == 0, "fixture envelope signature invalid")


def cli_unixfs_block(payload):
    """The one dag-pb block that holds small UnixFS metadata, such as a release head."""
    def varint(value):
        result = bytearray()
        while value >= 128:
            result.append((value & 127) | 128)
            value >>= 7
        return bytes(result + bytes([value]))
    need(0 < len(payload) <= 256 * 1024, "fixture metadata exceeds single-block bound")
    unixfs = b"\x08\x02\x12" + varint(len(payload)) + payload + b"\x18" + varint(len(payload))
    return b"\x0a" + varint(len(unixfs)) + unixfs


def cli_v0_cid(payload):
    """The CIDv0 (Qm...) the seed publishes release heads and releases under."""
    number, cid = int.from_bytes(b"\x12\x20" + hashlib.sha256(cli_unixfs_block(payload)).digest(), "big"), ""
    while number:
        number, digit = divmod(number, 58)
        cid = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"[digit] + cid
    return cid


def cli_metadata_cid(cid, payload):
    if cid.startswith("Qm"):
        need(cid == cli_v0_cid(payload), "fixture metadata CID bytes differ")
        return
    need(cid.startswith("b"), "fixture metadata CID unsupported")
    encoded = cid[1:].upper()
    raw = base64.b32decode(encoded + "=" * (-len(encoded) % 8))
    need(raw[:1] == b"\x01", "fixture metadata CID version unsupported")
    if raw[1:2] == b"\x70":
        payload = cli_unixfs_block(payload)
    else:
        need(raw[1:2] == b"\x55", "fixture metadata CID codec unsupported")
    need(raw[2:4] == b"\x12\x20" and raw[4:] == hashlib.sha256(payload).digest(),
         "fixture metadata CID bytes differ")


def cli_inventory(root, manifest):
    inventory = manifest["files"]
    need(isinstance(inventory, dict) and inventory, "immutable payload inventory required")
    actual = {str(path.relative_to(root)) for path in cli_path(root, "payload").rglob("*") if path.is_file()}
    need(actual == set(inventory), "immutable payload inventory is incomplete")
    for relative, binding in inventory.items():
        path = cli_path(root, relative)
        need(relative.startswith("payload/") and path.is_file(), "inventoried payload file required")
        need(path.stat().st_nlink == 1, "fixture payload uses a shared hard link")
        need(not any(part in ("identity", "private", "secrets") for part in path.relative_to(root).parts)
             and path.suffix not in (".key", ".pem", ".p12"), "package contains private key material")
        if path.suffix == ".json":
            def public(value):
                if isinstance(value, dict):
                    return all(not (key.lower().replace("_", "") in ("privkey", "privatekey", "secretkey", "signingkey", "devicekey") and item)
                               and public(item) for key, item in value.items())
                return not isinstance(value, list) or all(public(item) for item in value)
            need(public(cli_json(path)), "package JSON contains private key material")
        need(isinstance(binding["bytes"], int) and binding["bytes"] == path.stat().st_size,
             "fixture payload size differs")
        need(re.fullmatch(r"[0-9a-f]{64}", binding["sha256"]) and digest(path) == binding["sha256"],
             "fixture payload hash differs")
        need(binding["mode"] in (0o600, 0o644, 0o700, 0o755), "fixture installation mode invalid")
    need(not any(path.is_symlink() for path in (root / "payload").rglob("*")), "fixture payload contains a symlink")


def cli_model_fixture_capsule():
    return {"schema": "elastos.capsule/v1", "version": "0.1.0", "name": "model-update-hop-fixture",
            "role": "content", "type": "data", "entrypoint": "weights.gguf", "projections": ["content"],
            "model_content": {"format": "gguf", "quantization": "Q4_K_M", "engine": "llama.cpp",
                "consumer_interface": "elastos.provider.model", "consumer_interface_version": "0.1.0",
                "minimum_memory_mb": 8192, "license": {"spdx_id": "Apache-2.0", "path": "LICENSE"},
                "provenance": {"base_repository": "fixture/base", "base_revision": "a" * 40,
                    "base_license": {"spdx_id": "Apache-2.0", "path": "LICENSE.base"},
                    "quantized_repository": "fixture/quantized", "quantized_revision": "b" * 40,
                    "path": "PROVENANCE.md"}}}


def cli_model_fixture_object(manifest, mapping):
    entries = [{"path": path, "size": manifest["files"][relative]["bytes"],
                "sha256": manifest["files"][relative]["sha256"]} for path, relative in sorted(mapping.items())]
    closure = hashlib.sha256()
    for entry in entries:
        for value in (entry["path"], entry["sha256"], str(entry["size"])):
            closure.update(value.encode() + b"\0")
    return {"schema": "elastos.content.object.manifest/v1", "kind": "capsule",
            "content_digest": "sha256:" + closure.hexdigest(), "files": entries}


def cli_admit_model_fixture(root, manifest):
    fixture = manifest["model_fixture"]
    need(set(fixture) == {"package", "files"}
         and set(fixture["files"]) == {"capsule.json", "weights.gguf", "LICENSE", "LICENSE.base", "PROVENANCE.md"},
         "model fixture closure inventory differs")
    package = fixture["package"]
    mapping = fixture["files"]
    need(all(relative in manifest["files"] for relative in (package, *mapping.values())), "model fixture bytes absent")
    cid = manifest["files"][package]["cid"]
    encoded = cid[1:].upper()
    need(cid.startswith("b") and base64.b32decode(encoded + "=" * (-len(encoded) % 8))[:4] == b"\x01\x70\x12\x20",
         "model fixture package requires DAG-PB SHA-256 CIDv1")
    for relative in (package, *mapping.values()):
        binding = manifest["files"][relative]
        need(0 < binding["bytes"] <= 256 * 1024 and manifest["holder"]["content"].get(binding["cid"]) == relative,
             "model fixture holder CID mapping differs")
        cli_metadata_cid(binding["cid"], cli_path(root, relative).read_bytes())
    with tarfile.open(cli_path(root, package), mode="r:") as archive:
        members = archive.getmembers()
        need([member.name for member in members] == sorted(mapping)
             and all(member.isfile() and member.size == manifest["files"][mapping[member.name]]["bytes"] for member in members),
             "model fixture package inventory differs")
        for member in members:
            with archive.extractfile(member) as stream:
                need(stream.read() == cli_path(root, mapping[member.name]).read_bytes(), "model fixture package bytes differ")
    capsule = cli_model_fixture_capsule()
    need(cli_path(root, mapping["capsule.json"]).read_bytes() == json.dumps(capsule, sort_keys=True, separators=(",", ":")).encode(),
         "model fixture capsule bytes differ")
    entry = {"cid": cid, "capsule_manifest": capsule, "object_manifest": cli_model_fixture_object(manifest, mapping)}
    for publication in manifest["publications"].values():
        payload = cli_json(cli_path(root, publication["catalogue"]))["payload"]
        need(payload == {"schema": "elastos.model.catalog/v1", "published_at": 1, "expires_at": None, "entries": [entry]},
             "model fixture catalogue closure differs")


def cli_source_changes(repository):
    """What differs from the commit. The lab's record of a commit has no contents, and there git calls every link changed."""
    said = subprocess.check_output(["git", "status", "--porcelain", "-z"], cwd=repository, text=True)
    return runpy.run_path(str(Path(__file__).with_name("v3-acceptance") / "run.py"))["changed"](repository, said)


def cli_local_rehearsal(reference):
    match = re.fullmatch(r"local-rehearsal:([0-9a-f]{40}):([A-Za-z0-9][A-Za-z0-9_.-]{0,127})", reference)
    need(match is not None, "local rehearsal requires an exact source commit and fixture name")
    need(sys.platform in ("darwin", "linux"), "local rehearsal requires native Mac or Linux")
    need(not os.environ.get("CI") and not os.environ.get("GITHUB_ACTIONS"),
         "local rehearsal requires absent hosted CI authority")
    need(not os.environ.get("ELASTOS_CI_FIXTURE_REFERENCE"),
         "local rehearsal requires an empty artifact retrieval reference")
    need(os.environ.get("ELASTOS_CI_FIXTURE_SCOPE", "") in ("", "local-rehearsal"),
         "local rehearsal proof scope differs")
    repository = Path(__file__).resolve().parents[1]
    need(not cli_source_changes(repository),
         "local rehearsal requires a clean admitted source")
    source = {key: subprocess.check_output(["git", "rev-parse", ref], cwd=repository, text=True).strip()
              for key, ref in (("commit", "HEAD"), ("tree", "HEAD^{tree}"))}
    need(source["commit"] == match[1], "local rehearsal source commit differs from its selector")
    return source


def cli_admit(config, local_rehearsal=None):
    need(config["schema"] == "elastos.update-hop.fixture/v1", "unknown fixture schema")
    need(config["mode"] == CLI_MODE, "unknown fixture mode")
    root = Path(config["root"])
    need(root.is_absolute() and root.is_dir() and root.resolve() == root,
         "physical prepared fixture root required")
    need(not any(part in ("tmp", "private", "target") for part in root.parts), "stable CI fixture root required")
    pin = config["immutable"]
    need(pin["manifest"] == "manifest.json", "fixed manifest.json required")
    manifest_path = cli_path(root, pin["manifest"])
    expected = os.environ.get("ELASTOS_CI_FIXTURE_MANIFEST_SHA256", "")
    retrieval = os.environ.get("ELASTOS_CI_FIXTURE_REFERENCE", "")
    need(expected and expected == pin["sha256"] == digest(manifest_path), "independently pinned manifest differs")
    reference = pin["reference"]
    need(isinstance(reference, str) and re.fullmatch(r"[A-Za-z][A-Za-z0-9+.-]*:[^\s]{1,1024}", reference), "public immutable snapshot reference required")
    need(not retrieval or re.fullmatch(r"github-actions:[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+:[1-9][0-9]*", retrieval), "outer artifact retrieval reference invalid")
    manifest = cli_json(manifest_path)
    need(manifest["schema"] == config["schema"] and manifest["mode"] == CLI_MODE
         and manifest["reference"] == reference, "fixture manifest identity differs")
    need(isinstance(manifest["approval"], str) and manifest["approval"].strip(), "fixture approval required")
    scope = manifest.get("proof_scope", "production-positive")
    if local_rehearsal is not None:
        need(scope == "local-rehearsal" and reference == local_rehearsal,
             "local rehearsal fixture scope or reference differs")
        need(manifest["source"] == cli_local_rehearsal(local_rehearsal), "local rehearsal source tree differs")
        need(manifest["new"]["source"] == manifest["source"] and ("previous" in manifest or manifest["old"]["source"] == manifest["source"]),
             "local compiled Runtime source differs")
    else:
        need(scope in ("production-positive", "ci-rehearsal") and
             scope == os.environ.get("ELASTOS_CI_FIXTURE_SCOPE", "production-positive"), "fixture proof scope differs")
        need(not reference.startswith("local-rehearsal:"), "local fixture requires its explicit selector")
    refusals = CLI_REFUSALS if scope in ("ci-rehearsal", "local-rehearsal") else ()
    need(manifest["proof_kind"] in ("real-runtime", "harness-self-test"), "unknown proof kind")
    need(os.environ.get("ELASTOS_CI_REQUIRE_REAL_RUNTIME") != "1" or manifest["proof_kind"] == "real-runtime", "hosted acceptance requires real-runtime fixture")
    need(sys.platform in ("darwin", "linux") or manifest["proof_kind"] == "harness-self-test", "CLI installed proof requires native Mac or Linux")
    need(manifest["platform"] in CLI_PLATFORMS, "native Mac or Linux fixture platform required")
    if manifest["proof_kind"] == "real-runtime":
        need(manifest["platform"] == cli_host_platform(), "fixture host architecture differs")
    for binding in (manifest["source"], manifest["old"]["source"], manifest["new"]["source"]):
        need(all(re.fullmatch(r"[0-9a-f]{40}", binding[key]) for key in ("commit", "tree")), "exact source commit/tree required")
    need(manifest["old"]["version"] != manifest["new"]["version"], "different old/new versions required")
    need(manifest["channel"] in ("canary", "jetson-test"), "isolated fixture channel required")
    signer = manifest["signer_did"]
    need(isinstance(signer, str) and signer.startswith("did:key:z"), "pinned fixture signer required")
    cli_inventory(root, manifest)
    installer = cli_path(root, manifest["installer"])
    need(manifest["installer"] in manifest["files"], "frozen installer missing from inventory")
    env = cli_environment(root)
    need(cli_installer_metadata(installer, env) == [signer, ""], "frozen installer signer or blank HEAD_CID differs")
    selectors = manifest["selectors"]
    need(set(selectors) == {"m1-install", "m2-discovery"}, "fixed CLI selectors required")
    for selector, positive in (("m1-install", "old"), ("m2-discovery", "new")):
        need(selectors[selector] == {"positive": positive, "refusals": list(refusals)}, "selector phase mapping differs")
    expected_phases = (set(CLI_PHASES) if refusals else {"old", "new"}) | ({CLI_SYSTEM_PHASE} if "previous" in manifest else set())
    if "previous" in manifest and refusals:
        expected_phases.add(CLI_UNSIGNED_ROLLBACK)
        if CLI_NEVER_READY in manifest:
            expected_phases.add(CLI_NEVER_READY)
    need(set(manifest["publications"]) == expected_phases, "complete scoped publication set required")
    for phase, publication in manifest["publications"].items():
        need(set(publication) == {"head", "release", "receipt", "binary", "components", "catalogue"}, "publication snapshot incomplete")
        need(all(relative in manifest["files"] for relative in publication.values()), "publication bytes missing from inventory")
        head, release = (cli_json(cli_path(root, publication[key])) for key in ("head", "release"))
        receipt = cli_json(cli_path(root, publication["receipt"]))
        expected_version = cli_phase_version(manifest, phase)
        for key, envelope, domain in (("head", head, "elastos.release.head.v1"), ("release", release, "elastos.release.v1")):
            need(envelope["payload"]["version"] == expected_version and envelope["payload"]["channel"] == manifest["channel"], "publication version/channel differs")
            need(envelope["payload"]["schema"] == ("elastos.release.head/v1" if key == "head" else "elastos.release/v1"), "publication schema differs")
            if phase == CLI_UNSIGNED_ROLLBACK:
                need(envelope == cli_unsigned_envelope(root, manifest, publication, key),
                     "unsigned rollback differs from the pinned payload")
            else:
                wrong = phase == "wrong-signer-" + key
                need((envelope["signer_did"] != signer) == wrong, "publication signer phase differs")
                cli_signature(installer, cli_path(root, publication[key]), domain, envelope["signer_did"], env)
            cid = manifest["files"][publication[key]]["cid"]
            cli_metadata_cid(cid, cli_path(root, publication[key]).read_bytes())
            need(receipt["last_" + key + "_cid"] == cid, "publication receipt CID differs")
        release_binding = manifest["files"][publication["release"]]
        need(head["payload"]["latest_release_cid"] == release_binding["cid"]
             and head["payload"]["release_sha256"] == release_binding["sha256"], "head release binding differs")
        for key in ("binary", "components"):
            platforms = release["payload"]["platforms"]
            selected = manifest["platform"]
            if phase == "wrong-platform":
                need(selected not in platforms and len(platforms) == 1, "wrong-platform boundary differs")
                selected = next(iter(platforms))
                need(selected == cli_other_architecture(manifest["platform"]), "wrong-platform fixture is not the same system's other release")
            declared = platforms[selected][key]
            actual = manifest["files"][publication[key]]
            need(declared["cid"] == actual["cid"] and declared["size"] == actual["bytes"], "release artifact CID/size differs")
            need((declared["sha256"] != actual["sha256"]) == (phase == "tampered-binary" and key == "binary"), "release artifact hash phase differs")
        catalogue = manifest["files"][publication["catalogue"]]
        components = cli_json(cli_path(root, publication["components"]))
        catalog_signer = cli_json(cli_path(root, publication["catalogue"]))["signer_did"]
        need(components["model_catalog"]["head_cid"] == catalogue["cid"]
             and catalog_signer in components["model_catalog"]["publisher_dids"], "catalogue trust binding differs")
        cli_metadata_cid(catalogue["cid"], cli_path(root, publication["catalogue"]).read_bytes())
        cli_signature(installer, cli_path(root, publication["catalogue"]), "elastos.model.catalog.v1", catalog_signer, env)
    old = manifest["publications"]["old"]
    new = manifest["publications"].get("new", old)
    need(manifest["files"][old["binary"]]["sha256"] != manifest["files"][new["binary"]]["sha256"], "different old/new binaries required")
    if local_rehearsal is None and manifest.get("build"):
        build = cli_json(cli_path(root, manifest["build"]))
        build_reference = build.get("reference", "")
        need(build.get("proof_scope") != "local-rehearsal" and isinstance(build_reference, str)
             and not build_reference.startswith("local-rehearsal:"), "local build requires its explicit selector")
    if refusals:
        wrong_version = manifest["publications"]["wrong-version"]
        need(manifest["files"][wrong_version["binary"]]["sha256"] == manifest["files"][old["binary"]]["sha256"], "wrong-version must retain the baseline Runtime bytes")
        need(manifest["build"] in manifest["files"], "compiled CI hop receipt required")
        build = cli_json(cli_path(root, manifest["build"]))
        need(build["schema"] == "elastos.update-hop.build/v1" and build["status"] == "passed"
             and build["cleanup"]["passed"] and build["source"] == manifest["source"]
             and build["command"] in cli_build_commands(manifest["platform"]), "compiled CI hop provenance differs")
        need(build.get("proof_scope", "ci-rehearsal") == scope, "compiled hop proof scope differs")
        if local_rehearsal is not None:
            need(build.get("reference") == local_rehearsal, "compiled local hop reference differs")
        for name, publication in (("old", old), ("new", new)):
            need(build[name]["source"] == manifest[name]["source"] and build[name]["version"] == manifest[name]["version"]
                 and build[name]["sha256"] == manifest["files"][publication["binary"]]["sha256"], "compiled CI Runtime receipt differs")
        need(build["new"]["version_environment"] == manifest["new"]["version"], "next compiled version input differs")
    # A cross-version fixture publishes the previous release's own support as old.
    for key in ("components", "catalogue"):
        need(all(manifest["files"][publication[key]]["sha256"] == manifest["files"][new[key]]["sha256"]
                 for name, publication in manifest["publications"].items()
                 if not (key == "components" and (name == CLI_INSTALLER_CASE or name in ("old", CLI_UNSIGNED_ROLLBACK) and "previous" in manifest))),
             "qualified support bytes changed")
    if CLI_INSTALLER_CASE in manifest["publications"]:
        future = cli_json(cli_path(root, manifest["publications"][CLI_INSTALLER_CASE]["components"]))
        expected = cli_json(cli_path(root, new["components"]))
        extra = future.get("external", {}).pop(CLI_FUTURE_COMPONENT, None)
        need(future == expected and extra is not None and extra.get("platforms")
             and all(entry == {"strategy": CLI_FUTURE_KIND} for entry in extra["platforms"].values()),
             "unknown-kind components must be new's plus one unknown external kind")
    if "previous" in manifest:
        cli_admit_previous(root, manifest, env)
    else:
        need(CLI_TARGET_ENV not in os.environ, "hop target requires a previous release fixture")
    if manifest["proof_kind"] == "real-runtime":
        for publication in (old, new):
            cli_native_executable(cli_path(root, publication["binary"]), manifest["platform"])
    for owner in ("holder", "consumer"):
        mapping = manifest[owner]["files"]
        need(isinstance(mapping, dict) and mapping, owner + " public file mapping required")
        for target, relative in mapping.items():
            cli_path(root, target)
            need(relative in manifest["files"] and "identity" not in Path(target).parts
                 and Path(target).name not in ("sources.json", "runtime-coords.json", "host-process.lock", "ipfs-coords.json")
                 and "ipfs-coord" not in Path(target).parts,
                 "fixture mapping contains private identity or live state")
            need("ipfs-repo" not in Path(target).parts or Path(target).parts[Path(target).parts.index("ipfs-repo") + 1:] and
                 Path(target).parts[Path(target).parts.index("ipfs-repo") + 1] in ("blocks", "datastore"), "holder repository mapping must contain public CID storage only")
            if owner == "consumer":
                need(target not in ("components.json", "model-catalog.json") and not target.startswith(CLI_PUBLISHER + "/"), "consumer mapping overwrites installer metadata")
    holder = manifest["holder"]
    for required in (".local/bin/elastos", CLI_DATA + "/components.json", CLI_DATA + "/bin/ipfs-provider", CLI_DATA + "/bin/kubo"):
        need(required in holder["files"], "holder provider/CID closure incomplete")
    need(any(target.startswith(CLI_DATA + "/ipfs-repo/blocks/") for target in holder["files"]), "holder public CID blocks required")
    need(all(relative in manifest["files"] and manifest["files"][relative].get("cid") == cid for cid, relative in holder["content"].items()), "holder CID mapping differs from inventory")
    for publication in manifest["publications"].values():
        for key in ("head", "release", "binary", "components", "catalogue"):
            relative = publication[key]
            mapped = holder["content"].get(manifest["files"][relative]["cid"])
            need(mapped in manifest["files"] and manifest["files"][mapped]["sha256"] == manifest["files"][relative]["sha256"], "holder CID content mapping incomplete")
    need(manifest["files"][holder["files"][".local/bin/elastos"]]["sha256"] in
         {manifest["files"][publication["binary"]]["sha256"] for publication in (old, new)}, "holder Runtime differs from qualified binaries")
    if "model_fixture" in manifest:
        cli_admit_model_fixture(root, manifest)
    need({"config", "data", "support"} <= set(manifest["preserve"]), "config/data/support preservation paths required")
    for group, paths in manifest["preserve"].items():
        need(isinstance(paths, list) and paths, "empty preservation group")
        for relative in paths:
            cli_path(root, relative)
            need(any(target == relative or target.startswith(relative + "/") for target in manifest["consumer"]["files"]), "preservation bytes missing")
    for view in cli_support_views(manifest):
        if "initial_home" in manifest:
            cli_admit_home_support(root, view)
        cli_admit_setup(root, view)
    need(scope not in ("ci-rehearsal", "local-rehearsal") or manifest["proof_kind"] != "real-runtime" or "initial_home" in manifest,
         "native CI rehearsal requires the installed Home startup fixture")
    need(scope not in ("ci-rehearsal", "local-rehearsal") or manifest["proof_kind"] != "real-runtime" or "model_fixture" in manifest,
         "native CI rehearsal requires the signed model catalogue fixture")
    need(scope not in ("ci-rehearsal", "local-rehearsal") or manifest["proof_kind"] != "real-runtime" or "previous" in manifest,
         "native CI rehearsal starts from the pinned published release")
    disk = shutil.disk_usage(root)
    growth = 8 * sum(value["bytes"] for value in manifest["files"].values())
    need(disk.free >= growth, "fixture copies need more free disk space than the volume has")
    return manifest


def cli_native_executable(path, release_platform):
    with path.open("rb") as stream:
        header = stream.read(4096)
    arch, system = release_platform.split("-")
    if system == "linux":
        # ELF64 little-endian executable or position-independent executable for the release machine.
        machine = 0xb7 if arch == "aarch64" else 0x3e
        need(len(header) >= 20 and header[:6] == b"\x7fELF\x02\x01"
             and int.from_bytes(header[16:18], "little") in (2, 3)
             and int.from_bytes(header[18:20], "little") == machine, "qualified Runtime requires a native ELF executable for its platform")
        return
    cpu = 0x0100000c if arch == "aarch64" else 0x01000007
    magic = header[:4]
    if magic in (b"\xcf\xfa\xed\xfe", b"\xfe\xed\xfa\xcf"):
        endian = "little" if magic[0] == 0xcf else "big"
        need(len(header) >= 32 and int.from_bytes(header[4:8], endian) == cpu
             and int.from_bytes(header[12:16], endian) == 2, "qualified Runtime Mach-O architecture differs")
    elif magic in (b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf"):
        count, width = int.from_bytes(header[4:8], "big"), 20 if magic[-1] == 0xbe else 32
        need(0 < count <= 32 and len(header) >= 8 + count * width and
             any(int.from_bytes(header[8 + index * width:12 + index * width], "big") == cpu for index in range(count)), "qualified Runtime universal architecture differs")
    else:
        raise ValueError("qualified Runtime requires a native Mach-O executable")


def cli_missing_field(error):
    """Name the exact selector or fixture field a bare KeyError could not find."""
    return "required field " + (error.args[0] if error.args and isinstance(error.args[0], str) else "unnamed") + " missing"


def cli_error_place(error):
    """Where an error began: the outside function that failed, or else this file's own line, and the steps of this file
    that led there. Names and line numbers only: the error's own words can hold a private path."""
    frames = traceback.extract_tb(error.__traceback__)
    own = [frame for frame in frames if frame.filename == cli_error_place.__code__.co_filename]
    if not own:
        return ""
    last = frames[-1]
    operation = " ".join((last.line or "").split())[:120] if last is own[-1] else Path(last.filename).stem + "." + last.name
    return ", in " + operation + ", steps " + " > ".join(frame.name + ":" + str(frame.lineno) for frame in own)


def cli_safe_error(error, processes=None):
    """An error in public words. processes: names the last program that was started before it."""
    if isinstance(error, (OSError, subprocess.SubprocessError)):
        said = type(error).__name__
        # A failed request keeps the system's own error inside, and an answer has a number instead.
        cause = error.reason if isinstance(getattr(error, "reason", None), OSError) else error
        number = getattr(cause, "errno", None)
        # Other libraries put numbers of their own there. Only the system's come with the system's words.
        if number in errno.errorcode and cause.strerror == os.strerror(number):
            said += " " + errno.errorcode[number] + ", " + cause.strerror
        elif isinstance(error, urllib.error.HTTPError):
            said += " " + str(error.code)
        said += cli_error_place(error)
        started = getattr(processes, "processes", None)
        if started:
            said += ", last program " + getattr(started[-1], "label", "") + ", number " + str(len(started))
        return "fixture operation failed (" + said + ")"
    if isinstance(error, KeyError):
        return cli_missing_field(error)
    if isinstance(error, TypeError):
        return "fixture field type invalid" + cli_error_place(error)
    return str(error) or type(error).__name__ + cli_error_place(error)


def cli_inspect(config, local_rehearsal=None):
    manifest = cli_admit(config, local_rehearsal)
    return {"mode": CLI_MODE, "status": "admitted", "proof_kind": manifest["proof_kind"],
            "proof_scope": manifest.get("proof_scope", "production-positive"),
            "manifest_sha256": config["immutable"]["sha256"], "source": manifest["source"],
            "reference": manifest["reference"], "retrieval_reference": os.environ.get("ELASTOS_CI_FIXTURE_REFERENCE", ""),
            "selectors": manifest["selectors"], "installed_proof": "pending real command results"}


def cli_reclaim_xcode(applications, protected, growth, measure, remove):
    """Internal helper permits bounded fixture roots in compile-free tests."""
    need(applications.is_dir() and applications.resolve() == applications and not applications.is_symlink(), "physical Xcode application root required")
    need(protected and all(path.is_dir() and path.resolve() == path and path.parent == applications
                          and path.name in CI_XCODE_APPS for path in protected), "selected Xcode ancestry differs")
    removed = []
    disk = measure()
    before = disk.free
    for name in CI_XCODE_APPS:
        if disk.free >= growth:
            break
        path = applications / name
        if not path.exists() or path.is_symlink() or path in protected:
            continue
        need(path.is_dir() and path.resolve() == path and path.parent == applications, "reclaim Xcode ancestry differs")
        allocated = remove(path)
        need(not path.exists() and all(retained.is_dir() for retained in protected), "Xcode reclaim or preservation failed")
        disk = measure()
        removed.append({"app": name, "allocated_bytes": allocated, "free_bytes_after": disk.free})
    return {"status": "ready" if disk.free >= growth else "unavailable",
            "retained": sorted(path.name for path in protected), "removed": removed,
            "free_bytes_before": before, "free_bytes_after": disk.free, "total_bytes": disk.total, "planned_growth_bytes": growth}


def cli_reclaim_android(runner_home, runner_uid, receipt, measure, remove):
    """Internal helper allows test homes; public CI uses one fixed SDK path."""
    if receipt["status"] == "ready":
        return receipt
    need(runner_home.is_absolute() and runner_home.is_dir() and runner_home.resolve() == runner_home
         and not runner_home.is_symlink() and runner_home.stat().st_uid == runner_uid,
         "Android SDK runner home ancestry or owner differs")
    sdk = runner_home / "Library/Android/sdk"
    if not sdk.exists() and not sdk.is_symlink():
        return receipt
    for path in (runner_home / "Library", runner_home / "Library/Android", sdk):
        need(path.is_dir() and not path.is_symlink() and path.resolve() == path
             and path.stat().st_uid == runner_uid and path.is_relative_to(runner_home),
             "Android SDK ancestry or owner differs")
    before = measure()
    if before.free >= receipt["planned_growth_bytes"]:
        receipt.update(status="ready", free_bytes_after=before.free, total_bytes=before.total)
        return receipt
    allocated = remove(sdk)
    need(not sdk.exists() and runner_home.is_dir() and (runner_home / "Library/Android").is_dir(), "Android SDK reclaim exceeded its owned directory")
    disk = measure()
    receipt["removed"].append({"tool": "runner Android SDK", "allocated_bytes": allocated, "free_bytes_before": before.free, "free_bytes_after": disk.free})
    receipt.update(status="ready" if disk.free >= receipt["planned_growth_bytes"] else "unavailable",
                   free_bytes_after=disk.free, total_bytes=disk.total)
    return receipt


def cli_prepare_ci_disk():
    need(os.environ.get("CI") == "true" and os.environ.get("GITHUB_ACTIONS") == "true"
         and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted" and sys.platform == "darwin"
         and pwd.getpwuid(os.geteuid()).pw_name == "runner", "capacity reclaim requires a disposable hosted Mac runner")
    checkout = Path(__file__).resolve().parents[1]
    workspace_root = Path("/Users/runner/work")
    runner_temp = Path(os.environ.get("RUNNER_TEMP", ""))
    need(checkout.is_relative_to(workspace_root) and Path.cwd().resolve() == checkout
         and runner_temp.is_absolute() and runner_temp.is_dir() and runner_temp.resolve() == runner_temp
         and runner_temp.is_relative_to(workspace_root), "hosted runner workspace ancestry differs")
    applications = Path("/Applications")
    runner_home = Path("/Users/runner")
    android_sdk = runner_home / "Library/Android/sdk"

    def query(argv):
        proc = subprocess.run(argv, capture_output=True, text=True, timeout=30, check=False)
        need(proc.returncode == 0 and proc.stdout.strip(), "selected Xcode query failed")
        return proc.stdout.strip()

    selected = query(["/usr/bin/xcode-select", "-p"])
    sdk = query(["/usr/bin/xcrun", "--show-sdk-path"])

    def app(path):
        need(Path(path).is_absolute(), "selected Xcode path must be absolute")
        physical = Path(path).resolve(strict=True)
        need(physical.is_relative_to(applications) and len(physical.relative_to(applications).parts) >= 1, "selected Xcode must belong to Applications")
        return applications / physical.relative_to(applications).parts[0]

    protected = {app(selected), app(sdk)}
    if os.environ.get("DEVELOPER_DIR"):
        protected.add(app(os.environ["DEVELOPER_DIR"]))
    alias = applications / "Xcode.app"
    if alias.exists():
        protected.add(app(str(alias)))

    def remove(path):
        need(path.resolve() == path and not path.is_symlink() and
             (path == android_sdk or path.parent == applications and path.name in CI_XCODE_APPS and path not in protected),
             "hosted tool reclaim target differs")
        need(query(["/usr/bin/xcode-select", "-p"]) == selected
             and query(["/usr/bin/xcrun", "--show-sdk-path"]) == sdk, "selected Xcode changed before reclaim")
        # du measures the allowlisted bundle; free space is measured again after
        # the fixed argv deletion. No shell expansion or user path is involved.
        size = query(["/usr/bin/du", "-sk", str(path)])
        need(re.fullmatch(r"[0-9]+\s+" + re.escape(str(path)), size) is not None, "hosted tool size measurement differs")
        # The root-owned remover has its own deadline. Runner credentials cannot
        # reliably signal root children through sudo on every hosted image.
        program = "import shutil,signal,sys; signal.alarm(180); shutil.rmtree(sys.argv[1])"
        proc = subprocess.run(["/usr/bin/sudo", "-n", "/usr/bin/python3", "-I", "-c", program, str(path)],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=185, check=False)
        need(proc.returncode == 0, "allowlisted hosted tool reclaim failed")
        return int(size.split()[0]) * 1024

    # The pinned published release keeps CLI_PUBLISHED_RESERVE free before it creates its
    # update controller: below it, its Home starts without one ("Free disk space before
    # updating") and the journey cannot run.
    growth = 20 * 1024**3 + CLI_PUBLISHED_RESERVE
    receipt = cli_reclaim_xcode(applications, protected, growth,
                                lambda: shutil.disk_usage(checkout), remove)
    receipt["image_inventory"] = "https://github.com/actions/runner-images/blob/4da2307112a0fad2fd2ecaca8ba7d08683b8c581/images/macos/macos-15-arm64-Readme.md"
    try:
        receipt = cli_reclaim_android(runner_home, os.geteuid(), receipt,
                                       lambda: shutil.disk_usage(checkout), remove)
        need(query(["/usr/bin/xcode-select", "-p"]) == selected
             and query(["/usr/bin/xcrun", "--show-sdk-path"]) == sdk, "selected Xcode changed after reclaim")
        need(receipt["status"] == "ready",
             "hosted Mac capacity unavailable: free=" + str(receipt["free_bytes_after"]) + " total=" + str(receipt["total_bytes"]) + " planned_growth=" + str(receipt["planned_growth_bytes"]))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        error.capacity = receipt
        raise
    return receipt


def cli_planted_source(root):
    """A copy of the committed source with the one line of CLI_NEVER_READY_PLANT. This checkout stays as it is."""
    copy = root / "never-ready-source"
    copy.mkdir(mode=0o700)
    repository = Path(__file__).resolve().parents[1]
    # The files, not git's own copy of them: a lab machine has git's record of the commit without the contents.
    for name in filter(None, subprocess.check_output(["git", "ls-files", "-z"], cwd=repository).decode().split("\0")):
        (copy / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(repository / name, copy / name, follow_symlinks=False)
    name, before, planted = CLI_NEVER_READY_PLANT
    path = copy / name
    text = path.read_text()
    need(text.count(before) == 1, "the planted line has no single place in " + name)
    path.write_text(text.replace(before, planted + before))
    return copy


def cli_later_source(root, target_version=None):
    """What a build script needs to build the two later releases itself: this source's version, which must follow the
    published one, the version after it, and the copy with the planted line."""
    new_version = cli_next_version(cli_previous_pin()["version"], target_version)
    need(not cli_source_changes(Path(__file__).resolve().parents[1]),
         "the later releases need a clean admitted source")
    root.mkdir(mode=0o700)
    return {"version": cli_advance_version(new_version), "source": str(cli_planted_source(root))}


def cli_build_hop(root, runtime, previous, local_rehearsal=None, target_version=None, never_ready=False, programs=None,
                  shipped=False):
    """Keep the pinned published Runtime as old; compile this source as the release after it
    (new, which old's CLI installs) and the one after that (next, which new's System applies).
    `programs` are those of this source which CLI_BUILT_BY has built already, for a release's target when `shipped`."""
    local_source = cli_local_rehearsal(local_rehearsal) if local_rehearsal is not None else None
    if local_source is None:
        need(os.environ.get("CI") == "true" and os.environ.get("GITHUB_ACTIONS") == "true"
             and sys.platform in ("darwin", "linux"), "disposable hop build requires native Mac or Linux CI")
    need(root.is_absolute() and not root.exists() and root.parent.resolve() == root.parent
         and not any(part in ("tmp", "private", "target") for part in root.parts), "fresh stable build root required")
    for path in programs.values() if programs else (runtime,):
        need(path.is_file() and not path.is_symlink(), "built Runtime input is unavailable")
    disk = shutil.disk_usage(root.parent)
    need(disk.free >= 4 * 1024**3, "hop rebuild needs more free disk space than the volume has")
    pin = cli_previous_pin()
    new_version = cli_next_version(pin["version"], target_version)
    system_version = cli_advance_version(new_version)
    published = cli_previous_release(previous / "release.json", pin)
    release_platform = cli_host_platform()
    need(release_platform in published["platforms"], "previous release has no build for this host")
    published_binary = previous / "elastos"
    need(published_binary.is_file() and not published_binary.is_symlink()
         and digest(published_binary) == published["platforms"][release_platform]["binary"]["sha256"],
         "previous release Runtime differs from its signed hash")
    need(not cli_source_changes(Path.cwd()), "hop build requires a clean admitted source")
    root.mkdir(mode=0o700)
    source = local_source or {key: subprocess.check_output(["git", "rev-parse", ref], text=True).strip()
              for key, ref in (("commit", "HEAD"), ("tree", "HEAD^{tree}"))}
    old = root / "elastos-old"
    shutil.copyfile(published_binary, old)
    old.chmod(0o755)
    cli_native_executable(old, release_platform)
    processes = CliProcesses(root)
    command = cli_build_commands(release_platform)[-1 if shipped else 0]
    receipt = {"schema": "elastos.update-hop.build/v1", "source": source, "command": command,
               "target_version": new_version, "status": "failed"}
    if local_rehearsal is not None:
        receipt.update(proof_scope="local-rehearsal", reference=local_rehearsal)
    if programs:
        receipt["built_by"] = CLI_BUILT_BY
    try:
        reply = processes.command([str(old), "--version"], cli_environment(root), root, "old-version", timeout=15)
        need(reply["exit"] == 0 and not processes.text("old-version", "stderr")
             and processes.text("old-version") == "elastos " + pin["version"] + "\n", "previous release Runtime version differs")
        receipt["old"] = {"version": pin["version"], "sha256": digest(old), "source": published["source"],
                          "release_sha256": pin["release_sha256"], "version_environment": None}
        planted = ((CLI_NEVER_READY, "build-never-ready", system_version),) if never_ready else ()
        for name, label, version in (("new", "build-next", new_version), (CLI_SYSTEM_PHASE, "build-system", system_version), *planted):
            env = dict(os.environ)
            env["ELASTOS_RELEASE_VERSION"] = version
            build_timeout = 1800
            if programs is None:
                checkout = cli_planted_source(root) if name == CLI_NEVER_READY else Path(__file__).resolve().parents[1]
                built = processes.command(command, env, checkout / "elastos", label, timeout=build_timeout)
                need(not built.get("timed_out"), f"{name} Runtime build timed out after {build_timeout} s")
                need(built["exit"] == 0, name + " Runtime build failed")
            binary = root / {"new": "elastos-new", CLI_SYSTEM_PHASE: "elastos-system"}.get(name, "elastos-" + name)
            shutil.copyfile(runtime if programs is None else programs[name], binary)
            binary.chmod(0o755)
            size = binary.stat().st_size
            need(size <= CLI_UPDATER_FILE_LIMIT, f"{name} Runtime has {size} bytes, and the updaters that people have "
                 f"refuse a file of more than {CLI_UPDATER_FILE_LIMIT}")
            cli_native_executable(binary, release_platform)
            reply = processes.command([str(binary), "--version"], cli_environment(root), root, name + "-version", timeout=15)
            need(reply["exit"] == 0 and processes.text(name + "-version") == "elastos " + version + "\n"
                 and not processes.text(name + "-version", "stderr")
                 and digest(binary) not in {value["sha256"] for value in receipt.values() if isinstance(value, dict) and "sha256" in value},
                 name + " Runtime exact version or bytes differ")
            receipt[name] = {"version": version, "sha256": digest(binary), "source": source, "version_environment": version}
            if name == CLI_NEVER_READY:
                receipt[name]["planted"] = list(CLI_NEVER_READY_PLANT)
                shutil.rmtree(root / "never-ready-source", ignore_errors=programs is not None)
        need(not cli_source_changes(Path.cwd())
             and all(subprocess.check_output(["git", "rev-parse", ref], text=True).strip() == source[key]
                     for key, ref in (("commit", "HEAD"), ("tree", "HEAD^{tree}"))), "hop source changed during build")
        if local_rehearsal is not None:
            need(cli_local_rehearsal(local_rehearsal) == source, "local hop source changed during build")
        receipt["status"] = "passed"
    finally:
        receipt["cleanup"] = processes.cleanup()
        receipt["cleanup"]["passed"] = not receipt["cleanup"]["errors"]
        write(root / "build.json", receipt)
    need(receipt["cleanup"]["passed"], "hop builder cleanup failed")
    return receipt


def cli_home_activation_descriptor(registry, component_platform):
    descriptor = registry.get("external", {}).get("home")
    need(isinstance(descriptor, dict) and isinstance(descriptor.get("platforms"), dict),
         "Home activation binding is absent or invalid")
    platforms = descriptor["platforms"]
    keys = (component_platform, *CLI_PLATFORM_ALIASES.get(component_platform, ()), "*")
    selected = next((platforms[key] for key in keys if key in platforms), None)
    need(isinstance(selected, dict), "Home activation binding has no valid platform")
    install_path = selected.get("install_path")
    if install_path is None:
        install_path = descriptor.get("install_path")
    need(install_path == "capsules/home",
         "Home activation binding must resolve to capsules/home")
    return descriptor


def cli_entrypoint(name, old=False):
    """What Home opens of an app: its page, or the program of an app of its own. Apps such as People and
    Library are pages in the published release and apps of their own in this source."""
    if name == "gba-nonogram":
        return "nonogram.gba"
    return name + ".component.wasm" if name in CLI_SEALED_CAPSULES and not old else "browser/index.html"


def cli_qualified_home(support_home, component_platform, name="home", old=False):
    """Admit an already built app and the native Home provider."""
    support_home = support_home.resolve()
    registry = cli_json(cli_path(support_home, "components.json"))
    cli_home_activation_descriptor(registry, component_platform)
    native = cli_path(support_home, "bin/localhost-provider")
    info = native.lstat()
    need(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_mode & 0o111,
         "qualified localhost provider is unavailable")
    descriptor = registry["external"]["localhost-provider"]
    selected = descriptor["platforms"][component_platform]
    need(selected["checksum"] == "sha256:" + digest(native)
         and selected.get("install_path", descriptor.get("install_path")) == "bin/localhost-provider",
         "qualified localhost provider binding differs")
    entry = registry["capsules"][name]
    need(entry["install_path"] == "capsules/" + name and entry["entrypoint"] == cli_entrypoint(name, old),
         "qualified Home entrypoint differs")
    page = cli_entrypoint(name, old) == "browser/index.html"
    capsule_root = cli_path(support_home, "capsules/" + name)
    paths = []
    for path in sorted(capsule_root.rglob("*")):
        relative = path.relative_to(support_home).as_posix()
        cli_path(support_home, relative)
        info = path.lstat()
        need(stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode) and info.st_nlink == 1,
             "qualified Home tree contains an unsupported file")
        if path.is_file():
            need(not set(path.relative_to(capsule_root).parts) & {"identity", "target", "node_modules", ".git"},
                 "qualified Home tree contains private or build state")
            paths.append(path)
    installed = cli_json(capsule_root / "capsule.json")
    need(installed["name"] == name and installed["entrypoint"] == entry["entrypoint"], "qualified Home manifest differs")
    if name == "gba-nonogram":
        need(installed.get("role") == "content" and installed.get("type") == "data" and not installed.get("execution")
             and installed.get("viewer") == "gba-emulator"
             and installed.get("requires") == [{"name": "gba-emulator", "kind": "capsule"}]
             and all(capsule_root / text in paths for text in ("LICENSE", "ATTRIBUTION.md")),
             "qualified Nonogram package differs")
    else:
        need(installed["execution"] == ("web-projection" if page else "component"), "qualified Home manifest differs")
    document = capsule_root / entry["entrypoint"]
    need(entry["entrypoint_sha256"] == "sha256:" + digest(document)
         and entry["entrypoint_size"] == document.stat().st_size, "qualified Home document binding differs")
    assets = [{"path": path.relative_to(capsule_root).as_posix(), "sha256": "sha256:" + digest(path),
               "size": path.stat().st_size} for path in paths if path.is_relative_to(capsule_root / "browser")]
    need(entry["browser_assets"] == assets and bool(assets) == page, "qualified Home browser asset closure differs")
    return entry, paths, descriptor


def cli_admit_home_support(root, manifest):
    fixture = manifest["initial_home"]
    need(set(fixture) == {"entrypoint", "files"}
         and fixture["entrypoint"] == "capsules/home/browser/index.html", "initial Home fixture differs")
    mapping = manifest["consumer"]["files"]
    setup_components = cli_view_setup_components(manifest)
    native_paths = {"bin/" + name for name in setup_components if name not in CLI_PACKED}
    expected = set(cli_setup_files(manifest)) | {CLI_OPENER}
    if "did-provider" in setup_components:
        expected |= cli_manifest_files(manifest) | {"capsules/did-provider/capsule.json"}
    need(fixture["files"] == sorted(expected) and native_paths <= expected
         and CLI_OPENER in expected and "capsules/home/capsule.json" in expected and fixture["entrypoint"] in expected,
         "initial Home support closure is incomplete")
    if "did-provider" in setup_components:
        need("capsules/did-provider/capsule.json" in mapping,
             "installed DID helper manifest is absent from Home support")
    # Without a previous release, one support set persists across the update.
    need("previous" in manifest or all(any(target == path or target.startswith(path + "/") for path in manifest["preserve"]["support"])
                                       for target in native_paths), "initial Home native support preservation is incomplete")
    components = cli_json(cli_path(root, manifest["publications"][manifest.get("support_of", "old")]["components"]))
    platform_name = cli_component_platform(manifest["platform"])
    cli_home_activation_descriptor(components, platform_name)
    entry = cli_capsule_entries(root, manifest, components)["home"]
    need(entry["install_path"] == "capsules/home" and entry["entrypoint"] == "browser/index.html",
         "signed Home entrypoint differs")
    document = manifest["files"][mapping[fixture["entrypoint"]]]
    need(entry["entrypoint_sha256"] == "sha256:" + document["sha256"] and entry["entrypoint_size"] == document["bytes"],
         "signed Home document differs from the inventory")
    installed = cli_json(cli_path(root, mapping["capsules/home/capsule.json"]))
    need(installed["name"] == "home" and installed["entrypoint"] == entry["entrypoint"]
         and installed["execution"] == "web-projection", "inventoried Home manifest differs")
    assets = [{"path": target.removeprefix("capsules/home/"), "sha256": "sha256:" + manifest["files"][mapping[target]]["sha256"],
               "size": manifest["files"][mapping[target]]["bytes"]}
              for target in sorted(expected, key=lambda one: one.split("/"))  # as a walk through the folder names them
              if target.startswith("capsules/home/browser/")]
    need(entry["browser_assets"] == assets, "signed Home browser closure differs from the inventory")
    for target in sorted(native_paths):
        native = manifest["files"][mapping[target]]
        descriptor = components["external"][Path(target).name]
        selected = descriptor["platforms"][platform_name]
        need(selected["checksum"] == "sha256:" + native["sha256"] and selected["cid"] == native["cid"]
             and selected["size"] == native["bytes"]
             and selected.get("install_path", descriptor.get("install_path")) == target
             and native["mode"] & 0o111, "signed native Home support differs from the inventory")
    opener = manifest["files"][mapping[CLI_OPENER]]
    need(opener["mode"] == 0o700, "initial Home opener ownership mode differs")
    for target in expected:
        binding = manifest["files"][mapping[target]]
        relative = manifest["holder"]["content"].get(binding.get("cid"))
        need(relative in manifest["files"] and manifest["files"][relative]["sha256"] == binding["sha256"],
             "initial Home support CID closure differs")


# The older profile left these out even when the release offered them separately.
CLI_HOME_MEDIA = ("media-viewer", "gba-emulator", "gba-nonogram")
CLI_WEB_CAPSULES = ("home", "home-desk", "system", "library", "chat-room",  # Home's page, and the desktop that it draws
                    "people", "inbox", "browser", "wallet", "wallet-walletconnect",  # contacts, and what apps may do
                    "assistant",  # a talk
                    "helper", "agent-host",  # the apps for agents, which a release signs by name
                    *CLI_HOME_MEDIA)
# Of these, what this source has as an app of its own, without a page.
CLI_SEALED_CAPSULES = ("home-desk", "people", "system", "library", "chat-room", "inbox", "browser", "wallet", "assistant",
                       "helper", "agent-host", "wallet-walletconnect", "media-viewer", "gba-emulator")
# The journey of a buyer of films (scripts/v3-acceptance/buyer_update.py) adds what a Home needs for paid content. Its
# variable names the folder of the media tools. Both releases also serve the helpers of a seller and of the
# Homes that keep the keys, outside their Home profile.
CLI_CONTENT_ENV = "ELASTOS_UPDATE_HOP_CONTENT"
CLI_CONTENT = os.environ.get(CLI_CONTENT_ENV)
CLI_CONTENT_APPS = ("marketplace", "creator", "elacity-player", "custody") if CLI_CONTENT else ()
CLI_CONTENT_PROVIDERS = ("chain-provider",) if CLI_CONTENT else ()
CLI_CONTENT_BESIDE = ("media-provider",) if CLI_CONTENT else ()
CLI_MEDIA_TOOLS = "media-tools.tar.gz"
CLI_WEB_CAPSULES += CLI_CONTENT_APPS
CLI_SEALED_CAPSULES += ("marketplace",) if CLI_CONTENT else ()
# Home-profile providers whose status must match the running Runtime; the update
# journey compares their startup warnings before and after the update.
CLI_PROTECTED_PROVIDERS = ("protected-content-protect-provider", "protected-content-decrypt-provider")
# The installed Home must start its confined DID helper on each release host.
CLI_DID_SETUP = ("did-provider",)
CLI_NATIVE_OPTIONAL = (*CLI_DID_SETUP, "elastos-component-worker", "elastos-home-icon")
CLI_OPTIONAL_ON_PREVIOUS = (*CLI_NATIVE_OPTIONAL, "home-desk", "helper", "agent-host", *CLI_HOME_MEDIA)
# The old helper. 2.0.2 starts the runtime of its apps only with it, so everybody who updates has it. This source starts nothing
# of the kind, and the journey's releases of it do not list it: System's update takes it away, and each way back brings it back.
CLI_PREVIOUS_ONLY = ("shell",)
# The same for packages with a page: Home's own page draws the desktop now, and Wallet connects MetaMask and UniSat
# through Home's own page. Their folders can stay after an update; the new Home names them nowhere and gives nothing of
# them out (NO_LONGER_A_PAGE in browser_capsules.rs). The old release links a wallet of another program with wallet-metamask.
CLI_PREVIOUS_PAGES = ("home-gui", "wallet-metamask", "wallet-unisat")
CLI_PACKED = (*CLI_WEB_CAPSULES, *CLI_PREVIOUS_PAGES)
CLI_BUNDLE_STORE = "capsules/by-cid"
CLI_ARCHIVE_KEY = "ElastOS/System/Auth/recovery-archive.key.enc"
# The published release keeps the wallet key open. When the owner sets a passphrase it goes, and
# the locked key takes its place.
CLI_OPEN_WALLET_KEY = "ElastOS/SystemServices/Wallet/wallet-key.hex"
CLI_WALLET_KEY = "ElastOS/SystemServices/Wallet/wallet-key.enc"
CLI_V3_DATA = (CLI_ARCHIVE_KEY, CLI_WALLET_KEY,
               "ElastOS/System/Auth/bundle-revocations.json", "ElastOS/System/Auth/agent-records.json", CLI_BUNDLE_STORE)
CLI_BASE58 = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
# A signed component app that asks for nothing and ends by itself.
CLI_SIGNED_APP = Path(__file__).resolve().parents[1] / "elastos/tests/fixtures/components/asks-nothing/bundle"
# A running Home asks its owner about the publisher, and the command says so with the key as Home shows it (ask_publisher.rs).
CLI_UNTRUSTED_REFUSAL = "publisher_not_approved"
CLI_UNTRUSTED_SAYS = "Nobody on this Home has approved this app's publisher (key {key}). Open Home, compare the key and approve it, then try again."
# The owner wraps the recovery key in the live journey after the upgrade.
CLI_KEY_BACKEND = "passphrase-argon2id"
# From killing the new release to the previous Home being ready. Well under the 120 s a
# silent release is given, so passing shows that the crash itself started the rollback.
CLI_CRASH_RETURN_SECONDS = 60
CLI_CHANGED_REFUSAL = "bundle_signature_names_another_cid"
CLI_DOCUMENT_SHA256 = hashlib.sha256(b"My Home upgrade document.\n").hexdigest()
# 3.0 opens Browser only when the release has everything that Browser's manifest names, so the journey's releases have it.
CLI_BROWSER_NEEDS = ("net-provider", "exit-provider", "browser-engine-adapter")
CLI_DATA_PROVIDERS = ("object-provider", "wallet-provider", *CLI_BROWSER_NEEDS, *CLI_CONTENT_PROVIDERS)
CLI_NATIVE_SETUP = ("ipfs-provider", "kubo", "localhost-provider", *CLI_DATA_PROVIDERS, *CLI_NATIVE_OPTIONAL, *CLI_PROTECTED_PROVIDERS)
CLI_SETUP_COMPONENTS = (*CLI_WEB_CAPSULES, *CLI_NATIVE_SETUP)
# A release brings the helper for blockchains, and the journey's small releases do not. System asks for it when somebody
# looks there, and Home writes down this one answer. It counts as soon as the journey's releases have that helper.
CLI_NO_CHAIN_HELPER = () if "chain-provider" in CLI_NATIVE_SETUP else (
    "elastos_server::api::gateway::gateway_system_app: a request of System failed status=502 Bad Gateway "
    "why=no provider for scheme: chain",)
CLI_SETUP_ARTIFACTS = tuple(name + ".tar.gz" if name in CLI_WEB_CAPSULES else name for name in CLI_SETUP_COMPONENTS)
CLI_HOME_CACHE = (".elastos-cid", ".elastos-artifact-sha256")
CLI_LOCALHOST_METADATA = "localhost-provider-capsule-metadata.tar.gz"
CLI_ENGINE_ARCHIVE = "llama-server-linux-amd64.tar.gz"
# A release ships the manifest of each helper beside its program. 3.0 starts a helper only with the rights its manifest
# names, and the one that 2.0.2 left names none. localhost-provider's lies in the archive above.
CLI_MANIFEST_PROVIDERS = (*CLI_DATA_PROVIDERS, "ipfs-provider", *CLI_DID_SETUP)
# Home opens Wallet's connection to other wallets only when its package holds the project number of the relay service.
CLI_CONNECTOR = "capsules/wallet-walletconnect/vendor/connector.json"
CLI_RELEASE_SUPPORT = (*("bin/" + name for name in (*CLI_NATIVE_SETUP, *CLI_PREVIOUS_ONLY)),
                       *("capsules/" + name + "/" for name in (*CLI_PACKED, "localhost-provider", *CLI_MANIFEST_PROVIDERS)))


def cli_localhost_metadata_info(descriptor, platform_name):
    metadata = descriptor.get("capsule_metadata")
    if metadata is None:
        return None
    need(isinstance(metadata, dict) and isinstance(metadata.get("platforms"), dict),
         "localhost metadata descriptor is invalid")
    keys = (platform_name, *CLI_PLATFORM_ALIASES.get(platform_name, ()), "*")
    selected = next((metadata["platforms"][key] for key in keys
                     if key in metadata["platforms"]), None)
    need(isinstance(selected, dict)
         and selected.get("install_path", metadata.get("install_path")) == "capsules/localhost-provider"
         and selected.get("extract_path") == "localhost-provider"
         and selected.get("release_path") == CLI_LOCALHOST_METADATA
         and re.fullmatch(r"sha256:[0-9a-f]{64}", selected.get("checksum", ""))
         and isinstance(selected.get("size"), int) and 0 < selected["size"] <= 16 * 1024**2
         and not any(selected.get(key) for key in ("url", "source", "strategy", "binary_path")),
         "localhost metadata archive binding differs")
    return selected


def cli_localhost_metadata(platform_name):
    """The manifest and icons of localhost-provider as a release packs them, from this source: its row and its archive."""
    folder, name, output = Path(__file__).resolve().parents[1] / "elastos/capsules/localhost-provider", "localhost-provider", io.BytesIO()
    with gzip.GzipFile(fileobj=output, mode="wb", filename="", mtime=0) as compressed, \
            tarfile.open(fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for file in ("capsule.json", *(f"icons/icon-{size}.png" for size in (32, 64, 128, 256))):
            raw = (folder / file).read_bytes()
            member = tarfile.TarInfo(name + "/" + file)
            member.size, member.mode, member.mtime = len(raw), 0o600, 0  # as the journey's other archives
            archive.addfile(member, io.BytesIO(raw))
    raw = output.getvalue()
    return {"install_path": "capsules/" + name, "platforms": {platform_name: {
        "release_path": CLI_LOCALHOST_METADATA, "extract_path": name, "install_path": "capsules/" + name,
        "checksum": "sha256:" + hashlib.sha256(raw).hexdigest(), "size": len(raw)}}}, raw


def cli_localhost_metadata_files(raw, selected):
    need(len(raw) == selected["size"] and "sha256:" + hashlib.sha256(raw).hexdigest() == selected["checksum"],
         "qualified localhost metadata archive checksum or size differs")
    files, seen, total = {}, set(), 0
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(raw), mode="rb") as compressed:
            tar_bytes = compressed.read(16 * 1024**2 + 1)
        need(len(tar_bytes) <= 16 * 1024**2, "localhost metadata archive expansion exceeds bound")
        with tarfile.open(fileobj=io.BytesIO(tar_bytes), mode="r:") as archive:
            for member in archive:
                name = member.name.removeprefix("./").rstrip("/")
                path = Path(name)
                need(len(seen) < 1024 and name and not path.is_absolute() and path.as_posix() == name and ".." not in path.parts
                     and (name == "localhost-provider" or name.startswith("localhost-provider/"))
                     and name not in seen and (member.isdir() or member.isfile())
                     and member.mode in (0o600, 0o644, 0o700, 0o755), "unsafe localhost metadata archive member")
                seen.add(name)
                if member.isdir():
                    continue
                relative = path.relative_to("localhost-provider").as_posix()
                need(relative != "." and not set(path.parts) & {"identity", ".git", "target", "node_modules"}
                     and path.name not in CLI_HOME_CACHE and path.suffix not in (".key", ".pem", ".p12"),
                     "unsafe localhost metadata archive file")
                total += member.size
                need(0 <= member.size <= 16 * 1024**2 and total <= 16 * 1024**2,
                     "localhost metadata archive expansion exceeds bound")
                data = archive.extractfile(member).read()
                need(len(data) == member.size, "localhost metadata archive member is truncated")
                # Runtime's tar xzf inherits main's owner-only umask; fs::copy keeps that mode.
                files["capsules/localhost-provider/" + relative] = (data, member.mode & ~0o077)
    except (tarfile.TarError, OSError, EOFError) as error:
        raise ValueError("qualified localhost metadata archive is invalid") from error
    file_names = {"localhost-provider/" + target.removeprefix("capsules/localhost-provider/") for target in files}
    need(not any(parent.as_posix() in file_names for name in seen for parent in Path(name).parents),
         "localhost metadata archive file is used as a directory")
    capsule = files.get("capsules/localhost-provider/capsule.json")
    need(capsule is not None, "localhost metadata archive capsule manifest is absent")
    document = json.loads(capsule[0])
    need(isinstance(document, dict), "localhost metadata archive capsule manifest is invalid")
    icon = document.get("icon", "")
    need(isinstance(icon, str) and icon and not Path(icon).is_absolute()
         and Path(icon).as_posix() == icon and ".." not in Path(icon).parts
         and all("capsules/localhost-provider/" + icon + "/icon-" + str(size) + ".png" in files
                 for size in (32, 64, 128, 256)), "localhost metadata archive icon closure is incomplete")
    return files


def cli_setup_files(manifest):
    return {target: relative for target, relative in manifest["consumer"]["files"].items()
            if target.startswith(tuple("capsules/" + name + "/" for name in (*CLI_PACKED, "localhost-provider", *CLI_DATA_PROVIDERS))) or target in
            tuple("bin/" + name for name in (*CLI_NATIVE_SETUP, *CLI_PREVIOUS_ONLY))}


def cli_manifest_files(manifest):
    """The manifests and icons that setup files do not name: an older release leaves out the identity helper, and the
    fixture of the published one has no manifest for ipfs-provider."""
    return {target for target in manifest["consumer"]["files"] if target.startswith(tuple(
        "capsules/" + name + "/" for name in CLI_MANIFEST_PROVIDERS if name not in CLI_DATA_PROVIDERS))}


def cli_candidate_support(manifest):
    """Every support file of the new release, with the manifest of each helper."""
    return sorted(cli_manifest_files(manifest) | set(cli_setup_files(manifest)))


def cli_view_setup_components(manifest):
    """The old view keeps only components its signed release supplied; new requires all."""
    if manifest.get("support_of") != "old":
        return CLI_SETUP_COMPONENTS
    artifacts = manifest["setup"]["artifacts"]
    return tuple(name for name, artifact in zip(CLI_SETUP_COMPONENTS, CLI_SETUP_ARTIFACTS)
                 if name not in CLI_OPTIONAL_ON_PREVIOUS or artifact in artifacts) + tuple(
                     name for name in CLI_PREVIOUS_ONLY if name in artifacts) + tuple(
                         name for name in CLI_PREVIOUS_PAGES if name + ".tar.gz" in artifacts)


def cli_support_view(manifest, release):
    """One release's installed support: old is the pinned previous release, new is this
    source. Without a previous release every publication shares one support set."""
    if "previous" not in manifest:
        return manifest
    previous, setup_files = manifest["previous"], cli_setup_files(manifest)
    manifest_files = cli_manifest_files(manifest)
    old = {name: value for name, value in manifest["publications"].items() if name in ("old", CLI_UNSIGNED_ROLLBACK)}
    if release in old:
        shared = {target: relative for target, relative in manifest["consumer"]["files"].items()
                  if target not in setup_files and target not in manifest_files}
        return {**manifest, "support_of": "old", "setup": previous["setup"], "consumer": {"files": {**shared, **previous["support"]}},
                "qualified_capsules": previous["qualified_capsules"], "publications": old}
    return {**manifest, "support_of": "new", "initial_home": {**manifest["initial_home"], "files": sorted({*setup_files, *manifest_files, CLI_OPENER})},
            "publications": {name: value for name, value in manifest["publications"].items() if name not in old}}


def cli_support_views(manifest):
    return [cli_support_view(manifest, release) for release in ("old", "new")] if "previous" in manifest else [manifest]


def cli_capsule_entries(root, manifest, components):
    """Qualified web capsule entries of one support set. A cross-version fixture publishes
    components.json as releases do, with an empty capsules map (release-platform-input.py),
    and keeps the qualified entries in an inventoried record beside it."""
    if "qualified_capsules" in manifest:
        need(components.get("capsules") == {}, "fixture components.json differs from a release's empty capsules map")
        return cli_json(cli_path(root, manifest["qualified_capsules"]))
    return components["capsules"]


def cli_admit_previous(root, manifest, env):
    """The old side must be the pinned published release, republished under the fixture signer."""
    previous = manifest["previous"]
    need(set(previous) == {"release", "published_components", "installer", "components", "setup", "support", "qualified_capsules"}
         and all(previous[key] in manifest["files"] for key in ("release", "published_components", "installer", "components", "qualified_capsules"))
         and manifest.get("qualified_capsules") in manifest["files"], "previous release fixture differs")
    pin = cli_previous_pin()
    release = cli_previous_release(cli_path(root, previous["release"]), pin)
    artifacts, old = release["platforms"][manifest["platform"]], manifest["publications"]["old"]
    need(manifest["old"]["version"] == pin["version"] and manifest["old"]["source"] == release["source"]
         and manifest["files"][old["binary"]]["sha256"] == artifacts["binary"]["sha256"]
         and manifest["files"][previous["published_components"]]["sha256"] == artifacts["components"]["sha256"]
         and old["components"] == previous["components"], "old publication is not the pinned release")
    build = cli_json(cli_path(root, manifest["build"]))
    target = cli_next_version(pin["version"], manifest.get("target_version"))
    need(cli_recorded_target(manifest, pin["version"]) == target == manifest["new"]["version"], "manifest target version differs")
    cli_check_build_versions(build, target, pin["version"])
    # New's System applies the release after it: this source compiled again, with new's support.
    system, new = manifest["publications"][CLI_SYSTEM_PHASE], manifest["publications"]["new"]
    need(manifest[CLI_SYSTEM_PHASE]["version"] == cli_advance_version(target)
         and manifest[CLI_SYSTEM_PHASE]["source"] == manifest["new"]["source"]
         and build[CLI_SYSTEM_PHASE]["version"] == manifest[CLI_SYSTEM_PHASE]["version"]
         and build[CLI_SYSTEM_PHASE]["sha256"] == manifest["files"][system["binary"]]["sha256"]
         and manifest["files"][system["binary"]]["sha256"] not in
             {manifest["files"][manifest["publications"][name]["binary"]]["sha256"] for name in ("old", "new")}
         and system["components"] == new["components"], "System publication is not this source's following release")
    if CLI_NEVER_READY in manifest:
        broken = manifest["publications"][CLI_NEVER_READY]
        entry = manifest[CLI_NEVER_READY]
        need(entry == {**build[CLI_NEVER_READY], "binary_sha256": entry.get("binary_sha256")}
             and entry["planted"] == list(CLI_NEVER_READY_PLANT) and entry["source"] == manifest["new"]["source"]
             and entry["version"] == cli_advance_version(target)
             and entry["sha256"] == entry["binary_sha256"] == manifest["files"][broken["binary"]]["sha256"]
             and entry["sha256"] not in {manifest["files"][manifest["publications"][name]["binary"]]["sha256"]
                                         for name in ("old", "new", CLI_SYSTEM_PHASE)},
             "the never-ready release is not the planted copy of this source")
    if manifest["proof_kind"] == "real-runtime":
        cli_native_executable(cli_path(root, system["binary"]), manifest["platform"])
    need(cli_installer_metadata(cli_path(root, previous["installer"]), env) == [manifest["signer_did"], ""],
         "previous installer signer or blank HEAD_CID differs")
    # Native support is published unpacked, so its signed hash binds the installed bytes;
    # fetch- or install-previous-release checked the archives (Kubo, capsules) by their signed hashes.
    published = cli_json(cli_path(root, previous["published_components"]))
    platform_name = cli_component_platform(manifest["platform"])
    for name in ("ipfs-provider", "localhost-provider", *CLI_DATA_PROVIDERS, *CLI_NATIVE_OPTIONAL, *CLI_PROTECTED_PROVIDERS,
                 *CLI_PREVIOUS_ONLY):
        if name in (*CLI_OPTIONAL_ON_PREVIOUS, *CLI_PREVIOUS_ONLY) and name not in published["external"]:
            need("bin/" + name not in previous["support"], "old support has an unpublished helper")
            continue
        signed = cli_platform_entry(published["external"][name], platform_name)
        need(manifest["files"][previous["support"]["bin/" + name]]["sha256"] == signed["checksum"].removeprefix("sha256:"),
             "old native support differs from the published release")
        if name in (*CLI_OPTIONAL_ON_PREVIOUS, *CLI_PREVIOUS_ONLY):
            need(name in previous["setup"]["artifacts"], "old helper is absent from setup")


def cli_home_archive(root, manifest, mapping, name="home"):
    output = io.BytesIO()
    with gzip.GzipFile(fileobj=output, mode="wb", filename="", mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for target, relative in sorted(mapping.items()):
                if not target.startswith("capsules/" + name + "/"):
                    continue
                raw = cli_path(root, relative).read_bytes()
                binding = manifest["files"][relative]
                need(len(raw) == binding["bytes"] and hashlib.sha256(raw).hexdigest() == binding["sha256"],
                     "Home archive input differs from inventory")
                member = tarfile.TarInfo(target.removeprefix("capsules/"))
                member.size, member.mode, member.mtime = len(raw), binding["mode"], 0
                archive.addfile(member, io.BytesIO(raw))
    return output.getvalue()


def cli_beside(side):
    """What both releases of a buyer's journey serve outside their Home profile: {artifact: component}. The seller's Home
    has these helpers, and its update brings the new ones."""
    if not CLI_CONTENT or side not in ("old", "new"):
        return {}
    return {**{name: name for name in ("custody-provider", *CLI_CONTENT_BESIDE)}, CLI_MEDIA_TOOLS: "media-tools"}


def cli_admit_setup(root, manifest):
    setup = manifest.get("setup")
    if setup is None:
        need(manifest["proof_kind"] == "harness-self-test",
             "real Runtime fixture requires signed setup artifacts")
        return {}
    has_metadata = "localhost_metadata" in setup
    setup_components = cli_view_setup_components(manifest)
    providers = CLI_MANIFEST_PROVIDERS if manifest.get("support_of") == "new" else ()
    setup_artifacts = tuple(name + ".tar.gz" if name in CLI_PACKED else name for name in setup_components)
    setup_artifacts += tuple(name + ".tar.gz" for name in providers)
    engine = cli_engine_recovery_needed(manifest["platform"], manifest["old"]["version"])
    required = set(setup_artifacts) | ({CLI_LOCALHOST_METADATA} if has_metadata else set())
    if engine:
        required.add(CLI_ENGINE_ARCHIVE)
    beside = cli_beside(manifest.get("support_of"))
    required |= set(beside)
    need(set(setup) == ({"artifacts", "localhost_metadata"} if has_metadata else {"artifacts"})
         and set(setup["artifacts"]) == required,
         "fixed setup artifact closure required")
    mapping = cli_setup_files(manifest)
    need(all("bin/" + name in mapping for name in setup_components if name not in CLI_PACKED)
         and all("capsules/" + name + "/" + cli_entrypoint(name, manifest.get("support_of") == "old") in mapping
                 for name in setup_components if name in CLI_PACKED),
         "setup output inventory is incomplete")
    if "did-provider" in setup_components:
        need("capsules/did-provider/capsule.json" in manifest["consumer"]["files"],
             "DID helper manifest is absent from Home support inventory")
    need(not any(Path(target).name in CLI_HOME_CACHE for target in mapping),
         "setup cache metadata belongs to installed setup")
    platform_name = cli_component_platform(manifest["platform"])
    for publication in manifest["publications"].values():
        components = cli_json(cli_path(root, publication["components"]))
        need(components.get("profiles", {}).get("home", {}).get("components") == list(setup_components),
             "fixed nonempty setup Home profile required")
        if engine:
            info = cli_platform_entry(components["external"]["llama-server"], platform_name)
            relative = setup["artifacts"][CLI_ENGINE_ARCHIVE]
            binding = manifest["files"][relative]
            need(info["release_path"] == CLI_ENGINE_ARCHIVE and info["checksum"] == "sha256:" + binding["sha256"]
                 and info["size"] == binding["bytes"] and manifest["holder"]["content"][info["cid"]] == relative,
                 "signed engine archive differs from the one served")
        for artifact, name in beside.items():
            info = cli_platform_entry(components["external"][name], platform_name)
            relative = setup["artifacts"][artifact]
            binding = manifest["files"][relative]
            # Both releases serve the same media tools, so the holder keeps one of the two.
            held = manifest["files"].get(manifest["holder"]["content"].get(info["cid"]), {})
            need(info["release_path"] == artifact and info["checksum"] == "sha256:" + binding["sha256"]
                 and info["size"] == binding["bytes"] and held.get("sha256") == binding["sha256"],
                 "signed content helper differs from the one served")
        for name, artifact in zip((*setup_components, *providers), setup_artifacts):
            relative = setup["artifacts"][artifact]
            need(relative in manifest["files"], "setup artifact missing from inventory")
            binding = manifest["files"][relative]
            component = components["external"][name]
            need(name in ("localhost-provider", *providers) or "capsule_metadata" not in component,
                 "setup component has unmodeled capsule metadata")
            if name in providers and artifact.endswith(".tar.gz"):
                component = component["capsule_metadata"]
            selected = component["platforms"][platform_name]
            target = ("capsules/" if artifact.endswith(".tar.gz") else "bin/") + name
            need(selected.get("release_path") == artifact and selected.get("install_path") == target
                 and not any(selected.get(key) for key in ("url", "source", "strategy"))
                 and selected.get("cid") == binding.get("cid")
                 and selected.get("checksum") == "sha256:" + binding["sha256"]
                 and selected.get("size") == binding["bytes"], "signed setup artifact binding differs")
            need(manifest["files"].get(manifest["holder"]["content"].get(binding["cid"]), {}).get("sha256") == binding["sha256"],
                 "setup holder artifact is missing")
            if name in CLI_PACKED:
                entry = cli_capsule_entries(root, manifest, components)[name]
                need(cli_path(root, relative).read_bytes() == cli_home_archive(root, manifest, mapping, name),
                     "Home setup archive differs from qualified bytes")
                need(selected.get("extract_path") == name
                     and entry["cid"] == binding["cid"] and entry["sha256"] == "sha256:" + binding["sha256"]
                     and entry["size"] == binding["bytes"], "Home setup package identity differs")
            elif artifact.endswith(".tar.gz"):
                files = manifest["consumer"]["files"]
                need(selected["extract_path"] == name and target + "/capsule.json" in files
                     and cli_path(root, relative).read_bytes() == cli_home_archive(root, manifest, files, name),
                     "provider metadata differs")
            else:
                need(relative == mapping[target] and binding["mode"] & 0o111
                     and not selected.get("extract_path"), "native setup artifact differs from output inventory")
        selected = cli_localhost_metadata_info(components["external"]["localhost-provider"], platform_name)
        need((selected is not None) == has_metadata, "localhost metadata setup closure differs")
        metadata_targets = {target for target in mapping if target.startswith("capsules/localhost-provider/")}
        if has_metadata:
            closure = setup["localhost_metadata"]
            need(set(closure) == {"artifact", "files"} and closure["artifact"] == CLI_LOCALHOST_METADATA,
                 "localhost metadata setup declaration differs")
            relative = setup["artifacts"][CLI_LOCALHOST_METADATA]
            binding = manifest["files"][relative]
            need(selected.get("cid") == binding.get("cid") and binding["sha256"] == selected["checksum"].removeprefix("sha256:")
                 and binding["bytes"] == selected["size"]
                 and manifest["files"].get(manifest["holder"]["content"].get(binding["cid"]), {}).get("sha256") == binding["sha256"],
                 "signed localhost metadata artifact differs")
            expected = cli_localhost_metadata_files(cli_path(root, relative).read_bytes(), selected)
            need(closure["files"] == sorted(expected) and metadata_targets == set(expected),
                 "localhost metadata output inventory is incomplete")
            for target, (raw, mode) in expected.items():
                output = manifest["files"][mapping[target]]
                need(output["bytes"] == len(raw) and output["sha256"] == hashlib.sha256(raw).hexdigest()
                     and output["mode"] == mode, "localhost metadata output binding differs")
        else:
            need(not metadata_targets, "localhost metadata output has no signed archive")
    return mapping


def cli_old_helpers(home_path):
    """The programs of CLI_PREVIOUS_ONLY that still lie in this Home."""
    folder = home_path / CLI_DATA / "bin"
    return [name for name in CLI_PREVIOUS_ONLY if os.path.lexists(folder / name)]


def cli_verify_setup_support(root, manifest, home_path):
    if "setup" not in manifest:
        need(manifest["proof_kind"] == "harness-self-test", "real Runtime setup closure is absent")
        return
    directory = home_path / CLI_DATA
    for target, relative in cli_setup_files(manifest).items():
        path, binding = cli_path(directory, target), manifest["files"][relative]
        need(path.exists() or path.is_symlink(), "installed setup support is missing: " + target)
        info = path.lstat()
        need(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == os.geteuid()
             and digest(path) == binding["sha256"] and info.st_size == binding["bytes"]
             and stat.S_IMODE(info.st_mode) == binding["mode"],
             "installed setup support differs: " + target)
    components = cli_json(directory / "components.json")
    platform_name = cli_component_platform(manifest["platform"])

    def cache_identity(name):
        # Runtime records a capsules-map entry when it has one, else the signed archive (as releases publish).
        entry = components["capsules"].get(name)
        if entry and entry.get("cid", "").strip():
            return entry["cid"], entry["sha256"]
        selected = cli_platform_entry(components["external"][name], platform_name)
        return selected["cid"], selected["checksum"]
    caches = [("capsules/" + name, cache_identity(name)) for name in cli_view_setup_components(manifest) if name in CLI_PACKED]
    if manifest.get("support_of") == "new":
        for name in CLI_MANIFEST_PROVIDERS:
            info = components["external"][name]["capsule_metadata"]["platforms"][platform_name]
            caches.append(("capsules/" + name, (info["cid"], info["checksum"])))
    if "localhost_metadata" in manifest["setup"]:
        selected = cli_localhost_metadata_info(components["external"]["localhost-provider"], platform_name)
        caches.append(("capsules/localhost-provider", (selected["cid"], selected["checksum"])))
        folder = directory / "capsules/localhost-provider"
        actual = {path.relative_to(directory).as_posix() for path in folder.rglob("*") if not path.is_dir()}
        expected = {target for target in cli_setup_files(manifest) if target.startswith("capsules/localhost-provider/")}
        need(actual == expected | {"capsules/localhost-provider/" + name for name in CLI_HOME_CACHE},
             "installed localhost metadata output closure differs")
    for folder, values in caches:
        for name, expected in zip(CLI_HOME_CACHE, values):
            path = cli_path(directory, folder + "/" + name)
            info = path.lstat()
            # Setup writes these receipts with the person's umask (at least 022): owned, not writable by others.
            regular = (stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == os.geteuid()
                       and stat.S_IMODE(info.st_mode) & 0o7022 == 0)
            actual = path.read_text() if regular else None
            if regular and name == ".elastos-artifact-sha256":
                # Archive receipts are bare sha256 hex; Homes set up by earlier releases keep the prefix.
                actual, expected = actual.removeprefix("sha256:"), expected.removeprefix("sha256:")
            need(regular and actual == expected + "\n", "installed setup cache identity differs")


# The cross-version hop starts from the newest published release. The pin names
# its maintainer-signed release by CID and SHA-256; pin-previous-release moves it.
CLI_TARGET_ENV = "ELASTOS_UPDATE_HOP_TARGET_VERSION"
CLI_PREVIOUS_PIN = Path(__file__).with_name("update-hop-previous-release.json")
CLI_PIN_ENV = "ELASTOS_UPDATE_HOP_PREVIOUS_PIN"
CLI_PREVIOUS_ORIGIN = "https://elastos.elacitylabs.com"
CLI_PREVIOUS_ASSETS_ORIGIN = "https://github.com/elastos/elastos-runtime/releases/download"
# The Home profile the journey installs, plus custody, which a release lists outside it (#238).
CLI_PREVIOUS_COMPONENTS = (*(name for name in CLI_SETUP_COMPONENTS if name not in CLI_HOME_MEDIA), "custody-provider", *CLI_CONTENT_BESIDE)


def cli_previous_components(published):
    """Require the older release's established components and retain a DID helper and the old helper if it shipped them."""
    external = published["external"]
    for name in CLI_PREVIOUS_COMPONENTS:
        need(name in external or name in CLI_OPTIONAL_ON_PREVIOUS, "previous release component is absent: " + name)
    return tuple(name for name in (*CLI_PREVIOUS_COMPONENTS, *CLI_PREVIOUS_ONLY, *CLI_PREVIOUS_PAGES) if name in external)


# The pinned published release creates its update controller only when the Runtime copy
# fits with this fixed reserve kept free (elastos-common FREE_SPACE_RESERVE_BYTES; #234).
CLI_PUBLISHED_RESERVE = 2 * 1024**3
# From this release on, System installs a release whose support changed (#246); the
# journey needs that of the pinned release.
CLI_SYSTEM_INSTALLS_CHANGED_SUPPORT = "0.8.0-alpha.7"
# Match the installer's signed release format. Build metadata does not affect precedence.
CLI_VERSION = (r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
               r"(?:-((?:alpha|beta|rc)\.(?:0|[1-9][0-9]*)))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?")


def cli_version_order(version):
    """Semantic version precedence: numeric core, a prerelease before its release, then the
    prerelease fields (numeric before alphanumeric, a shorter prefix first)."""
    match = re.fullmatch(CLI_VERSION, version) if isinstance(version, str) else None
    need(match is not None, "release version is not a plain semantic version")
    fields = [] if match[4] is None else match[4].split(".")
    return ([int(value) for value in match.groups()[:3]], match[4] is None,
            [(0, int(field), "") if field.isdigit() else (1, 0, field) for field in fields])


def cli_next_version(version, target_version=None):
    """Select the first upgrade only. A configured target also binds later fixture checks."""
    configured = os.environ.get(CLI_TARGET_ENV)
    if configured is not None:
        need(target_version is None or target_version == configured, "configured hop target version differs")
        target_version = configured
    if target_version is None:
        return cli_advance_version(version)
    need(cli_version_order(target_version) > cli_version_order(version),
         "hop target version must be newer than " + version)
    return target_version


def cli_advance_version(version):
    """The next release: the last numeric prerelease field, else the patch, plus one."""
    match = re.fullmatch(CLI_VERSION, version) if isinstance(version, str) else None
    need(match is not None, "release version is not a plain semantic version")
    if match[4] is None:
        return ".".join([match[1], match[2], str(int(match[3]) + 1)])
    fields = match[4].split(".")
    need(fields[-1].isdigit(), "prerelease version has no numeric field to advance")
    fields[-1] = str(int(fields[-1]) + 1)
    return ".".join(match.groups()[:3]) + "-" + ".".join(fields)


def cli_recorded_target(receipt, previous):
    # Older v1 receipts can prove only the default hop, with no external target.
    if "target_version" not in receipt and CLI_TARGET_ENV not in os.environ:
        return cli_advance_version(previous)
    return receipt.get("target_version")


def cli_check_build_versions(build, target, previous):
    need(isinstance(build, dict) and cli_recorded_target(build, previous) == target, "build target version differs")
    for name, version in (("new", target), (CLI_SYSTEM_PHASE, cli_advance_version(target))):
        entry = build.get(name, {})
        need(isinstance(entry, dict) and entry.get("version") == entry.get("version_environment") == version,
             name + " compiled version differs from the hop target")


def cli_unsigned_envelope(root, manifest, publication, key):
    """Keep the pinned payload and bind the head to the unsigned release bytes."""
    payload = cli_json(cli_path(root, manifest["publications"]["old"][key]))["payload"]
    if key == "head":
        binding = manifest["files"][publication["release"]]
        payload.update(latest_release_cid=binding["cid"], release_sha256=binding["sha256"])
    return {"payload": payload}


def cli_phase_version(manifest, phase):
    """Only the rollback refusal targets the pinned older release."""
    if phase == CLI_UNSIGNED_ROLLBACK:
        return manifest["old"]["version"]
    if phase in ("old", "new"):
        return manifest[phase]["version"]
    return cli_advance_version(manifest["new"]["version"])


CLI_PIN_FIELDS = {"version", "release_cid", "release_sha256", "head_cid", "signer_did"}


def cli_release_pin_fields(pin, schema, extra, label):
    if isinstance(pin, dict):
        need(not (CLI_PIN_FIELDS | {"schema", *extra}) - set(pin), label + " pin lacks " + ", ".join(sorted((CLI_PIN_FIELDS | {"schema", *extra}) - set(pin))))
    need(isinstance(pin, dict) and set(pin) == CLI_PIN_FIELDS | {"schema", *extra} and pin["schema"] == schema
         and re.fullmatch(r"[0-9a-f]{64}", pin["release_sha256"]) and pin["signer_did"].startswith("did:key:z")
         and re.fullmatch(r"Qm[1-9A-HJ-NP-Za-km-z]{44}", pin["head_cid"]),
         label + " pin differs")
    cli_advance_version(pin["version"])
    return pin


def cli_previous_pin(path=None):
    """The release that the journey starts from. The variable names another one: path 10 starts from two of its own."""
    return cli_release_pin_fields(cli_json(Path(path or os.environ.get(CLI_PIN_ENV) or CLI_PREVIOUS_PIN)), "elastos.update-hop.previous-release/v1", (), "previous release")


def cli_previous_release(path, pin):
    """Admit the maintainer-signed release bytes the pin names."""
    raw = path.read_bytes()
    need(hashlib.sha256(raw).hexdigest() == pin["release_sha256"], "previous release bytes differ from the pin")
    cli_metadata_cid(pin["release_cid"], raw)
    release = cli_json(path)
    with tempfile.TemporaryDirectory() as scratch:
        cli_signature(Path(__file__).with_name("install.sh"), path, "elastos.release.v1", pin["signer_did"], cli_environment(Path(scratch)))
    payload = release["payload"]
    need(release["signer_did"] == pin["signer_did"] and payload["schema"] == "elastos.release/v1"
         and payload["version"] == pin["version"]
         and all(re.fullmatch(r"[0-9a-f]{40}", payload["source"][key]) for key in ("commit", "tree")),
         "previous release identity differs")
    return payload


class BrokenDownload(ValueError):
    """A download whose connection ended before its last byte."""


def cli_again(read, address):
    """Read again after a broken connection or a busy server, at most five times in all. The caller
    compares the bytes with their pin after this, once: other bytes are not read again."""
    for number in range(1, 6):
        try:
            return read()
        except (OSError, BrokenDownload) as error:  # OSError: also urllib's errors and every timeout
            refused = error.code not in (408, 429, 500, 502, 503, 504) if isinstance(error, urllib.error.HTTPError) \
                else "CERTIFICATE_VERIFY_FAILED" in str(error)
            print(f"previous release download of {address}: try {number} of 5 failed: {error}", file=sys.stderr, flush=True)
            if refused or number == 5:
                raise
        time.sleep(5)
    raise AssertionError("unreachable")


def cli_url_bytes(url, limit, item=None):
    """Read bounded bytes through at most five redirects, preserving HTTPS."""
    label = item or url
    bound = f"previous release download {label} exceeds its {limit}-byte bound"

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    previous_scheme = None
    for hop in range(6):
        parsed = urllib.parse.urlsplit(url)
        loopback = parsed.hostname in ("127.0.0.1", "localhost", "::1")
        need(parsed.hostname and parsed.username is None and parsed.password is None
             and (parsed.scheme == "https" or (parsed.scheme == "http" and loopback))
             and not (previous_scheme == "https" and parsed.scheme != "https"),
             "previous release download requires HTTPS or loopback HTTP without a downgrade")
        handlers = [NoRedirect()]
        if loopback:
            handlers.append(urllib.request.ProxyHandler({}))
        opener = urllib.request.build_opener(*handlers)
        request = urllib.request.Request(url, headers={"Accept-Encoding": "identity"})
        try:
            try:
                response = opener.open(request, timeout=300)
            except urllib.error.HTTPError as error:
                error.close()
                if error.code not in (301, 302, 303, 307, 308):
                    raise
                need(hop < 5, "previous release download exceeds five redirects")
                location = error.headers.get("Location")
                need(location, "previous release redirect lacks a target")
                previous_scheme = parsed.scheme
                url = urllib.parse.urljoin(url, location)
                continue
            with response:
                need(response.status == 200 and response.headers.get("Content-Encoding", "identity") == "identity",
                     "previous release download requires unencoded HTTP 200")
                length = response.headers.get("Content-Length")
                if length is not None:
                    need(re.fullmatch(r"[0-9]+", length), "previous release download has invalid Content-Length")
                    need(int(length) <= limit, bound)
                raw = response.read(limit + 1)
                need(len(raw) <= limit, bound)
                if length is not None and len(raw) != int(length):
                    raise BrokenDownload("previous release download " + label + " is truncated")
            return raw
        except http.client.HTTPException as error:
            raise BrokenDownload("previous release download " + label + " failed: " + str(error)) from error


def cli_origin_bytes(path, limit):
    return cli_again(lambda: cli_url_bytes(CLI_PREVIOUS_ORIGIN + path, limit, item=path), CLI_PREVIOUS_ORIGIN + path)


def cli_pin_previous_release(path=None):
    """Pin the release the public seed serves now; run after each published release."""
    with tempfile.TemporaryDirectory() as directory:
        scratch = Path(directory)
        raw = cli_origin_bytes("/release-head.json", 64 * 1024)
        (scratch / "release-head.json").write_bytes(raw)
        head = cli_json(scratch / "release-head.json")
        cli_signature(Path(__file__).with_name("install.sh"), scratch / "release-head.json",
                      "elastos.release.head.v1", head["signer_did"], cli_environment(scratch))
        # Linux reaches the release through `update --rollback-to` this head.
        pin = {"schema": "elastos.update-hop.previous-release/v1", "version": head["payload"]["version"],
               "release_cid": head["payload"]["latest_release_cid"], "release_sha256": head["payload"]["release_sha256"],
               "head_cid": cli_v0_cid(raw), "signer_did": head["signer_did"]}
        (scratch / "release.json").write_bytes(cli_origin_bytes("/ipfs/" + pin["release_cid"], 1024 * 1024))
        cli_previous_release(scratch / "release.json", pin)
    write(path or CLI_PREVIOUS_PIN, pin)
    return pin


# The oldest release still meant to update in System; Homes on an older release run
# install.sh once. check-oldest-start holds every candidate to what its updater applies.
CLI_OLDEST_PIN = Path(__file__).with_name("update-hop-oldest-release.json")
# Strategies every release updater installs. Release preparation replaces source-build and
# release admission refuses local-copy, so neither reaches an older updater.
CLI_INSTALLED_KINDS = (None, "prebuilt", "source-build", "local-copy")


# An installed AI engine is a folder without write permission. The first release whose
# updater can replace one is this. While an older one still updates in System, a release
# ships the engine packages of 2.0.2 byte for byte, which every updater leaves alone.
# None: this system gets the engine that CI builds. A Home there that is older and has a
# local model runs install.sh once, and the release notes say so.
CLI_ENGINE_REPLACED_FROM = "3.0.0"
CLI_ENGINE_PACKAGES = {
    "darwin-arm64": "sha256:a3ba8ae214c761a6f96b34e2c3ee6a87fde4716063a130df07bb906ba05c2876",
    "linux-amd64": None,
    "linux-arm64": "sha256:cea0e983ea8e5f0e685623a784a14843234967560ec9074ef720dceaa644343c",
}


def cli_engine_recovery_needed(platform, version):
    return platform == "x86_64-linux" and cli_stable_start(version)


def cli_engine_archive(env):
    archive = env.get("V3_ENGINE_ARCHIVE")
    if not archive and env.get("V3_SAFE"):
        archive = Path(env["V3_SAFE"]) / "inputs/llama-server.tar.gz"
    return Path(archive) if archive and Path(archive).is_file() else None


def cli_engine_package(scratch):
    """Package the same pinned Linux engine as path 14, with the release packager."""
    recipes = cli_json(Path(__file__).with_name("release-upstream-recipes.json"))["recipes"]
    recipe = next(row for row in recipes if row["component"] == "llama-server" and row["platform"] == "linux-amd64")
    archive = cli_engine_archive(os.environ)
    need(archive, "the update from 2.0.2 needs the pinned Linux engine (V3_ENGINE_ARCHIVE)")
    recipe["source"]["path"] = str(archive.absolute())
    package = runpy.run_path(str(Path(__file__).with_name("release-upstream-input.py")))
    source = package["cached_input"](recipe["source"], scratch)
    package["take_from_archives"]([item["source"] for item in recipe["license"]["files"]], [source], scratch)
    return package["package"](recipe, scratch, scratch)


def cli_oldest_pin(path=None):
    pin = cli_release_pin_fields(cli_json(path or CLI_OLDEST_PIN), "elastos.update-hop.oldest-release/v1",
                                 ("components_schema", "component_kinds"), "oldest release")
    kinds = pin["component_kinds"]
    need(isinstance(pin["components_schema"], str)
         and isinstance(kinds, list) and all(isinstance(kind, str) for kind in kinds) and kinds == sorted(set(kinds)),
         "oldest release pin differs")
    return pin


def cli_component_kinds(manifest):
    """Every strategy a components manifest names, for artifacts and capsule metadata alike."""
    return {info.get("strategy") for component in manifest.get("external", {}).values()
            for descriptor in (component, component.get("capsule_metadata") or {})
            for info in descriptor.get("platforms", {}).values()}


def cli_pin_oldest_release(path=None, previous_path=None):
    """Make the pinned previous release the oldest that updates in System, from its signed
    components on every platform. Homes on an older release then run install.sh once."""
    pin = cli_previous_pin(previous_path)
    with tempfile.TemporaryDirectory() as directory:
        (Path(directory) / "release.json").write_bytes(cli_origin_bytes("/ipfs/" + pin["release_cid"], 1024 * 1024))
        release = cli_previous_release(Path(directory) / "release.json", pin)
    schemas, kinds = set(), set()
    for platform_name, artifacts in sorted(release["platforms"].items()):
        signed = artifacts["components"]
        raw = cli_origin_bytes("/ipfs/" + signed["cid"], signed["size"])
        need(len(raw) == signed["size"] and hashlib.sha256(raw).hexdigest() == signed["sha256"],
             platform_name + " components differ from their signed hash")
        manifest = json.loads(raw)
        schemas.add(manifest.get("schema"))
        kinds |= cli_component_kinds(manifest)
    need(len(schemas) == 1 and isinstance(next(iter(schemas)), str), "oldest release components schemas differ")
    oldest = {**{key: pin[key] for key in CLI_PIN_FIELDS}, "schema": "elastos.update-hop.oldest-release/v1",
              "components_schema": schemas.pop(), "component_kinds": sorted(kinds - set(CLI_INSTALLED_KINDS))}
    write(path or CLI_OLDEST_PIN, oldest)
    return oldest


def cli_check_oldest_start(manifest_path=None, oldest_path=None, previous_path=None, recipes_path=None):
    """The update journey from the oldest release that updates in System, as its admission
    subset: this checkout's components must be readable by that release's updater and use only
    kinds it installs. The full journey starts from the previous pin, so when both pins name one
    release it runs this start completely."""
    oldest, previous = cli_oldest_pin(oldest_path), cli_previous_pin(previous_path)
    need(cli_version_order(oldest["version"]) <= cli_version_order(previous["version"]),
         "the oldest System-update release is newer than the release users run now")
    same = oldest["head_cid"] == previous["head_cid"]
    need(not same or all(oldest[key] == previous[key] for key in CLI_PIN_FIELDS),
         "the oldest and previous release pins name one head with different releases")
    manifest = cli_json(manifest_path or Path(__file__).parent.parent / "components.json")
    remedy = (" Homes on " + oldest["version"] + " would need install.sh: move scripts/update-hop-oldest-release.json"
              " forward with pin-oldest-release and say so in the release notes, or ship this later.")
    need(manifest.get("schema") == oldest["components_schema"],
         "this release's components schema " + repr(manifest.get("schema")) + " is unreadable by " + oldest["version"] + "'s updater." + remedy)
    unknown = sorted(cli_component_kinds(manifest) - set(CLI_INSTALLED_KINDS) - set(oldest["component_kinds"]))
    need(not unknown, oldest["version"] + "'s updater refuses the whole release for component kind(s) " + ", ".join(unknown) + "." + remedy)
    if cli_version_order(oldest["version"]) < cli_version_order(CLI_ENGINE_REPLACED_FROM):
        recipes = cli_json(recipes_path or Path(__file__).with_name("release-upstream-recipes.json"))["recipes"]
        engines = {recipe["platform"]: recipe.get("published", {}).get("checksum")
                   for recipe in recipes if recipe["component"] == "llama-server"}
        need(engines == CLI_ENGINE_PACKAGES, "Homes before " + CLI_ENGINE_REPLACED_FROM + " cannot replace an installed AI engine:"
             " this release must ship the engine packages of 2.0.2 byte for byte, and its own only where that is decided." + remedy)
    return {"status": "passed", "oldest": oldest["version"], "previous": previous["version"], "full_journey": same}


def cli_platform_entry(descriptor, platform_name):
    selected = next((descriptor["platforms"][key] for key in (platform_name, "*") if key in descriptor.get("platforms", {})), None)
    need(isinstance(selected, dict) and selected.get("cid") and selected.get("release_path")
         and re.fullmatch(r"sha256:[0-9a-f]{64}", selected.get("checksum", "")) and isinstance(selected.get("size"), int),
         "previous release component is not a signed release artifact")
    return selected


def cli_previous_members(archive, prefix, destination):
    """Extract the regular files under prefix with the safety rules of the setup archives."""
    extracted = 0
    with tarfile.open(archive, mode="r:gz") as stream:
        for member in stream:
            name = member.name.removeprefix("./").rstrip("/")
            if not (name == prefix or name.startswith(prefix + "/")):
                continue
            path = Path(name)
            need(not path.is_absolute() and path.as_posix() == name and ".." not in path.parts
                 and (member.isdir() or member.isfile()), "unsafe previous release archive member")
            if member.isdir():
                continue
            relative = path.name if name == prefix else path.relative_to(prefix).as_posix()
            need(not set(Path(relative).parts) & {"identity", ".git", "target", "node_modules"}
                 and Path(relative).name not in CLI_HOME_CACHE, "unsafe previous release archive file")
            target = cli_path(destination, relative)
            target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            with stream.extractfile(member) as source, target.open("xb") as output:
                shutil.copyfileobj(source, output)
            need(target.stat().st_size == member.size, "previous release archive member is truncated")
            target.chmod(0o755 if member.mode & 0o111 else 0o600)
            extracted += 1
    need(extracted, "previous release archive is empty")


def cli_capsule_archive(folder, name, private=None):
    """A capsule archive as releases build it (publish-release.sh create_capsule_tar), from
    the files setup extracted, without setup's cache receipts. Returns each encoding a
    release may have used: the stored-deflate gzip of 2.0.0-rc.2 and later, then the host
    deflate of earlier releases; the caller keeps the one the signed descriptor names.
    Setup keeps no mode of a file, so `private` names the one that a release packed for its owner alone."""
    def normalize(info):
        if Path(info.name).name in CLI_HOME_CACHE:
            return None
        info.uid = info.gid = info.mtime = 0
        info.uname = info.gname = ""
        info.pax_headers = {}
        info.mode = 0o777 if info.issym() else (0o755 if info.isdir() or info.mode & 0o111 else 0o644)
        if info.name == private:
            info.mode = 0o600
        return info
    tar = io.BytesIO()
    with tarfile.open(fileobj=tar, mode="w", format=tarfile.PAX_FORMAT) as package:
        package.add(folder, arcname=name, filter=normalize)
    data = tar.getvalue()
    stored = io.BytesIO()
    stored.write(b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\xff")
    chunks = [data[i:i + 65535] for i in range(0, len(data), 65535)] or [b""]
    for index, chunk in enumerate(chunks):
        stored.write(bytes([1 if index == len(chunks) - 1 else 0]) + struct.pack("<HH", len(chunk), len(chunk) ^ 0xFFFF) + chunk)
    stored.write(struct.pack("<II", zlib.crc32(data) & 0xFFFFFFFF, len(data) & 0xFFFFFFFF))
    deflated = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=deflated, mtime=0) as compressed:
        compressed.write(data)
    return [stored.getvalue(), deflated.getvalue()]


# The signed release head and release name a source commit but no repository, so the
# verified release signer names it: a maintainer publishes its releases from one repository.
CLI_PREVIOUS_SOURCE_REPOSITORIES = {
    "did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe": "https://github.com/elastos/elastos-runtime.git"}


def cli_have_source(source, signer_did):
    """Git has the source of an earlier release, or fetches it from the repository that its signer publishes from."""
    repository = Path(__file__).resolve().parents[1]
    if subprocess.run(["git", "cat-file", "-e", source["commit"] + "^{commit}"], cwd=repository, capture_output=True).returncode:
        need(signer_did in CLI_PREVIOUS_SOURCE_REPOSITORIES, "previous release signer has no source repository")
        remote = CLI_PREVIOUS_SOURCE_REPOSITORIES[signer_did]
        print("previous release source: " + signer_did + " -> " + remote + " @ " + source["commit"], file=sys.stderr, flush=True)
        subprocess.run([sys.executable, "-I", str(repository / "scripts/repeat-download.py"), "--limit", "300", "--total", "600",
                        "git", "fetch", "--quiet", "--no-tags", "--depth=1", remote, source["commit"]],
                       cwd=repository, check=True)
        need(subprocess.check_output(["git", "rev-parse", "FETCH_HEAD"], cwd=repository, text=True).strip() == source["commit"],
             "previous release source fetch differs from its signed commit")
    need(subprocess.check_output(["git", "rev-parse", source["commit"] + "^{tree}"], cwd=repository, text=True).strip() == source["tree"],
         "previous release source tree differs")


def cli_previous_layout(output, release, component_platform, artifact, executable, receipt, signer_did):
    """Complete a previous release output that holds its admitted release.json, elastos and
    components.json: add the installer of its signed source, and lay its Home support out like
    a source Home so a fixture can publish it. artifact(selected) returns the path of a signed
    artifact's verified bytes; executable(descriptor, selected, target) writes the executable
    a signed archive installs."""
    (output / "elastos").chmod(0o755)
    # A release signs its source; its installer is that source's install.sh.
    source, repository = release["source"], Path(__file__).resolve().parents[1]
    cli_have_source(source, signer_did)
    installer = subprocess.check_output(["git", "show", source["commit"] + ":scripts/install.sh"], cwd=repository)
    need(installer.count(b"__MAINTAINER_DID__") == 1 and installer.count(b"__HEAD_CID__") == 1,
         "previous installer stamp placeholders differ")
    (output / "install.sh").write_bytes(installer)
    published = cli_json(output / "components.json")
    support = output / "support"
    (support / "bin").mkdir(mode=0o700, parents=True)
    external, capsules = {}, {}
    previous_components = cli_previous_components(published)
    for name in previous_components:
        descriptor = published["external"][name]
        selected = cli_platform_entry(descriptor, component_platform)
        external[name] = descriptor
        if name in CLI_PACKED:
            need(selected.get("extract_path") == name, "previous capsule archive layout differs")
            folder = support / "capsules" / name
            cli_previous_members(artifact(selected), name, folder)
            manifest = cli_json(folder / "capsule.json")
            document = folder / manifest["entrypoint"]
            capsules[name] = {"cid": "", "sha256": "", "size": 0, "platforms": [component_platform],
                              "install_path": "capsules/" + name, "entrypoint": manifest["entrypoint"],
                              "entrypoint_sha256": "sha256:" + digest(document), "entrypoint_size": document.stat().st_size,
                              **{key: manifest.get(key) for key in ("runtime_abi", "execution", "bus_contract", "wit_world_sha256")},
                              "projections": manifest.get("projections") or [],
                              "browser_assets": [{"path": path.relative_to(folder).as_posix(), "sha256": "sha256:" + digest(path),
                                                  "size": path.stat().st_size}
                                                 for path in sorted(folder.rglob("*")) if path.is_file() and path.is_relative_to(folder / "browser")]}
        elif selected.get("extract_path"):
            executable(descriptor, selected, support / "bin" / name)
        else:
            shutil.copyfile(artifact(selected), support / "bin" / name)
            (support / "bin" / name).chmod(0o755)
        metadata = descriptor.get("capsule_metadata")
        if name == "localhost-provider" and metadata is not None:
            selected = cli_platform_entry(metadata, component_platform)
            need(selected["release_path"] == CLI_LOCALHOST_METADATA, "previous localhost metadata archive differs")
            os.replace(artifact(selected), output / CLI_LOCALHOST_METADATA)
    if "did-provider" in previous_components:
        # The published binary's capsule manifest comes from its signed source tree.
        previous_manifest = subprocess.check_output(
            ["git", "show", source["commit"] + ":capsules/did-provider/capsule.json"], cwd=repository)
        manifest_path = support / "capsules/did-provider/capsule.json"
        manifest_path.parent.mkdir(mode=0o700, parents=True)
        manifest_path.write_bytes(previous_manifest)
    write(support / "components.json", {"schema": published["schema"], "capsules": capsules, "external": external,
                                        "profiles": {"home": {"components": [name for name in previous_components if name not in ("custody-provider", *CLI_CONTENT_BESIDE)]}}})
    shutil.rmtree(output / "artifacts")
    receipt["release"] = {"version": release["version"], "source": source, "binary_sha256": digest(output / "elastos"),
                          "components_sha256": digest(output / "components.json"), "installer_sha256": digest(output / "install.sh")}
    write(output / "previous.json", receipt)
    return receipt


def cli_fetch_previous_release(cache, output, pin_path=None):
    """Fetch the pinned release's Runtime, metadata and Home support from the seed by signed hash."""
    pin = cli_previous_pin(pin_path)
    need(cache.is_absolute() and output.is_absolute() and not output.exists() and output.parent.is_dir(),
         "fresh previous release output required")
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    output.mkdir(mode=0o700)
    release_platform = cli_host_platform()
    receipt = {"schema": "elastos.update-hop.previous-release-fetch/v1", "pin": pin, "downloaded": [], "cached": []}

    def fetch(cid, sha256, size, name, asset_name=None, fallback_path=None):
        # The release metadata is bound by its pinned hash; signed artifacts also by size.
        cached = cache / sha256
        if cached.is_file() and not cached.is_symlink() and digest(cached) == sha256:
            receipt["cached"].append(name)
        else:
            try:
                raw = cli_origin_bytes("/ipfs/" + cid, size or 1024 * 1024)
            except urllib.error.HTTPError as error:
                error.close()
                # The seed's IPFS gateway caps files at 100 MiB. GitHub binds the URL to the pinned version.
                if error.code != 404 or not asset_name:
                    raise
                try:
                    address = f"{CLI_PREVIOUS_ASSETS_ORIGIN}/v{release['version']}/{asset_name}"
                    raw = cli_again(lambda: cli_url_bytes(address, size or 1024 * 1024, item=asset_name), address)
                except urllib.error.HTTPError as asset_error:
                    asset_error.close()
                    # Canary releases can lack a GitHub tag. The seed bytes still need the signed size and hash.
                    if asset_error.code != 404 or not fallback_path:
                        raise
                    raw = cli_origin_bytes(fallback_path, size or 1024 * 1024)
            need(size in (None, len(raw)) and hashlib.sha256(raw).hexdigest() == sha256, name + " differs from its signed hash")
            partial = cache / (sha256 + ".partial")
            try:
                partial.write_bytes(raw)
                os.replace(partial, cached)
            finally:
                partial.unlink(missing_ok=True)
            receipt["downloaded"].append(name)
        target = cli_path(output, name)
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        shutil.copyfile(cached, target)
        return target

    def artifact(selected):
        return fetch(selected["cid"], selected["checksum"].removeprefix("sha256:"), selected["size"],
                     "artifacts/" + selected["release_path"])

    def executable(descriptor, selected, target):
        cli_previous_members(artifact(selected), selected["extract_path"], target.parent)
        os.replace(target.parent / Path(selected["extract_path"]).name, target)

    release = cli_previous_release(fetch(pin["release_cid"], pin["release_sha256"], None, "release.json"), pin)
    need(release_platform in release["platforms"], "previous release has no build for this host")
    artifacts = release["platforms"][release_platform]
    fetch(artifacts["binary"]["cid"], artifacts["binary"]["sha256"], artifacts["binary"]["size"],
          "elastos", asset_name="elastos-" + release_platform, fallback_path="/artifacts/elastos-" + release_platform)
    fetch(artifacts["components"]["cid"], artifacts["components"]["sha256"], artifacts["components"]["size"],
          "components.json")
    if cli_engine_recovery_needed(release_platform, release["version"]):
        engine = cli_json(output / "components.json")["external"]["llama-server"]
        os.replace(artifact(cli_platform_entry(engine, "linux-amd64")), output / CLI_ENGINE_ARCHIVE)
    return cli_previous_layout(output, release, cli_component_platform(release_platform), artifact, executable, receipt,
                               pin["signer_did"])


# A start that needs no published file: this release, compiled from its own source with its own lock files and packed by
# its own script. Its publisher is a key that nobody has when the build is over. The source is the one that the published
# release signs: an earlier commit with the same version number made another Home, and the lab saw nothing.
CLI_SOURCE_RELEASE = {"version": "2.1.0-rc.4", "signer": "did:key:z6MkgwHd2BCWe1jHMXPiR6H1q1RFPcv1YzhMbK5G1kBarbfe", "source": {
    "commit": "bfeefa0ff55efa95f86d4a3dda86907ab436bc0d", "tree": "def3514eb3969197276c20587d421e04f3a1c9d0"}}
# The releases that a buyer's journey compiles from their source: the one that its buyer starts from, and the one before.
CLI_SOURCE_RELEASES = {"2.1.0-rc.4": CLI_SOURCE_RELEASE, "2.1.0-rc.5": {**CLI_SOURCE_RELEASE, "version": "2.1.0-rc.5", "source": {
    "commit": "4fca48567ff725f90738062358dd698e03f05c1a", "tree": "59c8a6279f0010c341ab1f3d76f0428ccb80eb5b"}}}
CLI_SOURCE_PACK = """set -euo pipefail
source scripts/publish-release.sh
for name in "$@"; do
  if [[ "$name" == localhost-provider ]]; then build_packaged_provider_capsule_metadata_archive "$name"
  else build_packaged_capsule_archive any "$name"; fi
done
"""


def cli_build_source_release(work, output, kubo_cache, kept_target=None):
    """Compile CLI_SOURCE_RELEASE in `work` and leave in `output` what fetch-previous-release leaves, and beside it pin.json,
    which ELASTOS_UPDATE_HOP_PREVIOUS_PIN names to every later step. Kubo is the pinned upstream one, as in a release.
    `kept_target` is a Cargo folder that stays after the build, so that the next build of that source is quicker."""
    need(all(path.is_absolute() and not path.exists() and path.parent.is_dir() for path in (work, output)),
         "fresh work and output folders required")
    version, source = CLI_SOURCE_RELEASE["version"], CLI_SOURCE_RELEASE["source"]
    repository, release_platform = Path(__file__).resolve().parents[1], cli_host_platform()
    platform_name = cli_component_platform(release_platform)
    # Its script packs Wallet's connection with node, which a shell that nobody logged in to does not have on its PATH. Asked
    # before a quarter of an hour of compiling.
    paths = os.pathsep.join((os.environ["PATH"], f"{Path.home()}/.local/bin", "/opt/homebrew/bin", "/usr/local/bin"))
    need(shutil.which("node", path=paths) is not None, "node is required to pack the earlier release")
    cli_have_source(source, CLI_SOURCE_RELEASE["signer"])
    work.mkdir(mode=0o700)
    output.mkdir(mode=0o700)
    tree, packed, target = work / "source", work / "packed", Path(kept_target) if kept_target else work / "target"
    for folder in (tree, packed, output / "artifacts"):
        folder.mkdir(mode=0o700)
    subprocess.run(["git", "archive", "--output", str(work / "source.tar"), source["commit"]], cwd=repository, check=True)
    subprocess.run(["tar", "-xf", str(work / "source.tar"), "-C", str(tree)], check=True)
    # Nothing of this build comes from the settings of the build around it, but where its tools and crates are.
    env = {name: value for name, value in os.environ.items() if name in
           ("PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_AUTO_INSTALL", "CARGO_NET_OFFLINE", "CARGO_BUILD_JOBS")}
    env.update(PATH=paths, CARGO_TARGET_DIR=str(target), CARGO_BUILD_BUILD_DIR=str(target / "build"), ELASTOS_RELEASE_VERSION=version,
               TMPDIR=str(packed), COPYFILE_DISABLE="1")
    # A release's target, when this computer's Rust has it. Without it the programs need this system's own C library.
    triple = None
    if release_platform.endswith("-linux"):
        triple = release_platform.split("-")[0] + "-unknown-linux-musl"
        libraries = subprocess.check_output(["rustc", "--print", "target-libdir", "--target", triple], cwd=tree, env=env, text=True)
        triple = triple if Path(libraries.strip()).is_dir() else None
        env["CARGO_TARGET_" + (triple or "none").upper().replace("-", "_") + "_LINKER"] = "musl-gcc"
    else:
        env["MACOSX_DEPLOYMENT_TARGET"] = "11.0"
    made = target / (triple or "") / "release"

    def compile_program(folder, *names):
        subprocess.run(["cargo", "build", "--locked", "--release", *(("--target", triple) if triple else ()), *names],
                       cwd=folder, env=env, check=True, stdout=sys.stderr)

    template = cli_json(tree / "components.json")
    names = cli_previous_components(template)
    natives = [name for name in names if name not in (*CLI_PACKED, "kubo")]
    compile_program(tree / "elastos", "-p", "elastos-server", "--bin", "elastos")
    for name in natives:
        folder = tree / "capsules" / name
        compile_program(folder if folder.is_dir() else tree / "elastos/capsules" / name)
    # A release gets the number of its Wallet project from whoever makes it. This one asks no relay.
    (work / "project").write_text("update-journey-without-a-relay")
    env["ELASTOS_WALLETCONNECT_PROJECT_FILE"] = str(work / "project")
    pages = [name for name in names if name in CLI_PACKED]
    archives = subprocess.check_output(["bash", "-c", CLI_SOURCE_PACK, "pack", *pages, "localhost-provider"], cwd=tree, env=env, text=True)
    kubo, inputs = work / "kubo", work / "kubo-inputs"
    subprocess.run([sys.executable, str(repository / "scripts/ci-kubo-cache.py"), "fetch", platform_name, str(kubo_cache)],
                   check=True, stdout=sys.stderr)
    shutil.copytree(kubo_cache, inputs, ignore=shutil.ignore_patterns("capsules"))
    kubo.mkdir(mode=0o700)
    subprocess.run([str(tree / "scripts/seed-kubo-cache.sh"), str(inputs), str(kubo), platform_name], cwd=tree, env=env, check=True, stdout=sys.stderr)
    identity = {**cli_environment(work), "IPFS_PATH": str(work / "ipfs-repo")}
    subprocess.run([str(kubo / "bin/kubo"), "init", "--profile=test"], env=identity, check=True, capture_output=True)

    def binding(path):
        cid = subprocess.check_output([str(kubo / "bin/kubo"), "add", "--offline", "-Q", "--only-hash", "--cid-version=1", str(path)],
                                      env=identity, text=True).strip()
        return {"cid": cid, "checksum": "sha256:" + digest(path), "size": path.stat().st_size}

    def row(path, release_path, install_path, extract_path=None):
        shutil.copyfile(path, output / "artifacts" / release_path)
        return {**binding(path), "release_path": release_path, "install_path": install_path,
                **({"extract_path": extract_path} if extract_path else {})}

    external = {name: dict(template["external"][name]) for name in names}
    for name in natives:
        external[name]["platforms"] = {platform_name: row(made / name, name + "-" + platform_name, "bin/" + name)}
    kubo_archive = "kubo-" + platform_name + ".tar.gz"
    external["kubo"]["platforms"] = {platform_name: row(inputs / "capsules" / kubo_archive, kubo_archive, "bin/kubo", "kubo/ipfs")}
    for name, archive in zip((*pages, "localhost-provider"), archives.splitlines()):
        kept = row(Path(archive), CLI_LOCALHOST_METADATA if name == "localhost-provider" else name + ".tar.gz", "capsules/" + name, name)
        if name == "localhost-provider":
            external[name]["capsule_metadata"] = {"install_path": "capsules/" + name, "platforms": {"*": kept}}
        else:
            external[name]["platforms"] = {"*": kept}
    write(output / "components.json", {**template, "capsules": {}, "external": external})
    shutil.copyfile(made / "elastos", output / "elastos")
    (output / "elastos").chmod(0o755)

    key = work / "publisher.key"
    key.write_text(os.urandom(32).hex())
    key.chmod(0o600)

    def signed(payload, domain, name):
        canonical = json.dumps(payload, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
        reply = json.loads(subprocess.run([str(output / "elastos"), "sign-payload", "--domain", domain, "--key", str(key)],
                                          input=canonical, env=cli_environment(work), check=True, capture_output=True).stdout)
        write(output / name, {"payload": payload, "signature": reply["signature"], "signer_did": reply["signer_did"]})
        return reply["signer_did"], (output / name).read_bytes()

    bindings = {}
    for key_name, path in (("binary", output / "elastos"), ("components", output / "components.json")):
        bound = binding(path)
        bindings[key_name] = {"cid": bound["cid"], "sha256": bound["checksum"].removeprefix("sha256:"), "size": bound["size"]}
    try:
        release = {"schema": "elastos.release/v1", "channel": "canary", "version": version, "source": source,
                   "changes": ["Built from its source for the update journey"], "platforms": {release_platform: bindings}}
        signer, raw = signed(release, "elastos.release.v1", "release.json")
        head = {"schema": "elastos.release.head/v1", "channel": "canary", "version": version, "updated_at": 1,
                "latest_release_cid": cli_v0_cid(raw), "release_sha256": hashlib.sha256(raw).hexdigest()}
        _, head_raw = signed(head, "elastos.release.head.v1", "release-head.json")
    finally:
        key.unlink()
    pin = {"schema": "elastos.update-hop.previous-release/v1", "version": version, "release_cid": head["latest_release_cid"],
           "release_sha256": head["release_sha256"], "head_cid": cli_v0_cid(head_raw), "signer_did": signer}
    write(output / "pin.json", pin)

    def artifact(selected):
        return output / "artifacts" / selected["release_path"]

    def executable(descriptor, selected, place):
        cli_previous_members(artifact(selected), selected["extract_path"], place.parent)
        os.replace(place.parent / Path(selected["extract_path"]).name, place)

    receipt = {"schema": "elastos.update-hop.previous-release-build/v1", "pin": pin, "target": triple or "this computer's own",
               "compiler": subprocess.check_output(["rustc", "--version"], cwd=tree, env=env, text=True).strip()}
    receipt = cli_previous_layout(output, cli_previous_release(output / "release.json", pin), platform_name, artifact, executable,
                                  receipt, signer)
    shutil.rmtree(work)
    return receipt


def cli_keep_source_release(cache, work, kubo_cache, kept_target=None):
    """The release of cli_build_source_release as one file, release.tar, in a folder of `cache` that names its source. It is
    built when it is not there, and it counts only with the SHA-256 that stands beside it."""
    folder = cache / (CLI_SOURCE_RELEASE["source"]["commit"] + "-with-old-helper"  # what was kept before has none
                      + ("-with-content" if CLI_CONTENT else ""))
    kept, note = folder / "release.tar", folder / "release.sha256"
    if not (kept.is_file() and note.is_file() and digest(kept) == note.read_text().strip()):
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        # What a build that was stopped left behind.
        shutil.rmtree(work, ignore_errors=True)
        with tempfile.TemporaryDirectory(dir=folder) as fresh:
            made, packed = Path(fresh) / "release", Path(fresh) / "release.tar"
            try:
                cli_build_source_release(work, made, kubo_cache, *(() if kept_target is None else (kept_target,)))
            finally:
                shutil.rmtree(work, ignore_errors=True)  # gigabytes, also after a build that failed
            with tarfile.open(packed, "w") as archive:
                archive.add(made, arcname=".")
            packed.chmod(0o700)  # as a program: hand_on() of run.py takes those along
            note.write_text(digest(packed) + "\n")
            os.replace(packed, kept)
    return {"folder": str(folder), "sha256": digest(kept), "version": CLI_SOURCE_RELEASE["version"]}


def cli_install_previous_release(home_path, output, pin_path=None):
    """Install a disposable Home with the published install.sh (its one HTTPS download), set
    it up, roll it back to the pinned head over Carrier, and copy out what fetch-previous-release
    writes, each file checked against its signed hash."""
    pin = cli_previous_pin(pin_path)
    need(sys.platform == "linux", "the installed previous release is the Linux path")
    need(all(path.is_absolute() and not path.exists() and path.parent.is_dir() for path in (home_path, output)),
         "fresh previous release Home and output required")
    home_path.mkdir(mode=0o700)
    output.mkdir(mode=0o700)
    release_platform = cli_host_platform()
    component_platform = cli_component_platform(release_platform)
    runtime, data = home_path / ".local/bin/elastos", home_path / CLI_DATA
    installer = cli_origin_bytes("/install.sh", 1024 * 1024)
    (home_path / "install.sh").write_bytes(installer)
    receipt = {"schema": "elastos.update-hop.previous-release-fetch/v1", "pin": pin,
               "published_installer_sha256": hashlib.sha256(installer).hexdigest()}
    # The fixture also pins optional providers that the Home profile leaves out.
    for argv, timeout in ((["/bin/bash", "install.sh", "--install-only"], 900),
                          ([str(runtime), "setup", "--profile", "home", "--with",
                            ",".join((*CLI_PROTECTED_PROVIDERS, "custody-provider"))], 1800),
                          ([str(runtime), "update", "--rollback-to", pin["head_cid"], "--yes"], 1800)):
        proc = subprocess.Popen(argv, env={"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(home_path),
                                           "ELASTOS_COLLABORATION_STARTUP_MODE": "isolated"}, cwd=home_path,
                                stdin=subprocess.DEVNULL, stdout=sys.stderr, stderr=sys.stderr, start_new_session=True)
        try:
            code = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            code = None
        finally:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):  # nothing that runs is left of the group
                pass
            proc.wait()
        need(code == 0, "previous release Home step failed: " + " ".join(argv[1:3]))

    def take(path, name, sha256):
        need(path.is_file(), name + " is not installed")
        info = path.lstat()
        need(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and digest(path) == sha256, name + " differs from its signed hash")
        target = cli_path(output, name)
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        shutil.copyfile(path, target)
        return target

    def artifact(selected):
        # Native support installs unpacked; releases build capsule archives reproducibly.
        installed, name = cli_path(data, selected["install_path"]), "artifacts/" + selected["release_path"]
        if not selected.get("extract_path"):
            return take(installed, name, selected["checksum"].removeprefix("sha256:"))
        files = sorted(path.relative_to(installed).as_posix() for path in installed.rglob("*") if path.is_file())
        raw = next((candidate for private in (None, *(selected["extract_path"] + "/" + file for file in files))
                    for candidate in cli_capsule_archive(installed, selected["extract_path"], private)
                    if len(candidate) == selected["size"] and "sha256:" + hashlib.sha256(candidate).hexdigest() == selected["checksum"]), None)
        need(raw is not None, name + " differs from its signed hash")
        target = cli_path(output, name)
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        target.write_bytes(raw)
        return target

    def executable(descriptor, selected, target):
        # An upstream archive (Kubo) is not rebuilt: setup records the signed archive it
        # verified, and the executable it extracted, beside the archive's capsule metadata.
        metadata = cli_platform_entry(descriptor["capsule_metadata"], component_platform)
        receipts = cli_path(data, metadata["install_path"])
        recorded = {name: (receipts / name).read_text().strip().removeprefix("sha256:")
                    for name in (*CLI_HOME_CACHE, ".elastos-executable-sha256")}
        need((metadata["cid"], metadata["checksum"]) == (selected["cid"], selected["checksum"])
             and (recorded[".elastos-cid"], recorded[".elastos-artifact-sha256"]) == (selected["cid"], selected["checksum"].removeprefix("sha256:")),
             "installed " + target.name + " differs from its signed archive")
        take(cli_path(data, selected["install_path"]), target.relative_to(output).as_posix(),
             recorded[".elastos-executable-sha256"]).chmod(0o755)

    release = cli_previous_release(take(data / "installation/release.json", "release.json", pin["release_sha256"]), pin)
    need(release_platform in release["platforms"], "previous release has no build for this host")
    artifacts = release["platforms"][release_platform]
    take(runtime, "elastos", artifacts["binary"]["sha256"])
    take(data / "components.json", "components.json", artifacts["components"]["sha256"])
    receipt = cli_previous_layout(output, release, component_platform, artifact, executable, receipt, pin["signer_did"])
    shutil.rmtree(home_path)
    return receipt


def cli_release_connector(support, published, scratch):
    """The project number is no part of the source: whoever makes a release gives it. This source's package takes the one
    of the published release, through the script that releases use, unless the source Home was built with its own."""
    if (support / CLI_CONNECTOR).exists():
        return None
    need((published / CLI_CONNECTOR).is_file(), "the published release has no project number for Wallet's connection")
    app, project = scratch / "connector", scratch / "connector-project"
    # The manifest tells the release's script that this is the app of its own, which gets only the settings.
    app.mkdir()
    shutil.copyfile((support / CLI_CONNECTOR).parents[1] / "capsule.json", app / "capsule.json")
    project.write_text(cli_json(published / CLI_CONNECTOR)["project_id"])
    node = shutil.which("node")
    need(node is not None, "node is required to pack Wallet's connection")
    proc = subprocess.run([node, str(Path(__file__).with_name("stage-walletconnect-release.mjs")), str(app)],
                          env={**cli_environment(scratch), "ELASTOS_WALLETCONNECT_PROJECT_FILE": str(project)},
                          capture_output=True, timeout=120, check=False)
    need(proc.returncode == 0, "the release's own script did not pack Wallet's connection")
    return app / "vendor/connector.json"


def cli_raw_contents(execute, kubo, scratch, files):
    """The CIDs of many files, as Kubo gives each one with raw leaves. Kubo adds them as one folder and pins that
    folder once: a pin of its own for each file took most of the time of making the fixture on a Mac."""
    folder = Path(tempfile.mkdtemp(prefix="contents-", dir=scratch))
    for number, path in enumerate(files):
        os.link(path, folder / str(number))
    told = execute([str(kubo), "add", "--offline", "-r", "--progress=false", "--cid-version=1", "--raw-leaves=true",
                    str(folder)]).decode().splitlines()
    shutil.rmtree(folder)
    found = {}
    for line in told:
        words = line.split(" ")
        need(len(words) == 3 and words[0] == "added" and words[2] not in found, "Kubo named the added files unclearly")
        found[words[2]] = words[1]
    names = [f"{folder.name}/{number}" for number in range(len(files))]
    need(set(found) == {folder.name, *names}, "Kubo did not add each of the files")
    cids = [found[name] for name in names]
    for path, cid in zip(files, cids):
        if path.stat().st_size <= 256 * 1024:
            need(cid.startswith("bafk"), "Kubo gave a file another kind of CID")
            cli_metadata_cid(cid, path.read_bytes())
    return cids


def cli_generate_hop(root, runtime, next_runtime, system_runtime, build_receipt, support_home, previous,
                     local_rehearsal=None, localhost_metadata=None, target_version=None, never_ready_runtime=None, bundle_cid=None):
    """Generate a disposable signed hop from the pinned published release to this source
    and its refusal set for the admitted scope. `bundle_cid` is that program when it is built already: a machine that only
    tries programs has no crates to build it from."""
    local_source = cli_local_rehearsal(local_rehearsal) if local_rehearsal is not None else None
    if local_source is None:
        need(os.environ.get("CI") == "true" and os.environ.get("GITHUB_ACTIONS") == "true"
             and sys.platform in ("darwin", "linux"), "disposable refusal generation requires native Mac or Linux CI")
    need(root.is_absolute() and not root.exists() and root.parent.resolve() == root.parent
         and not any(part in ("tmp", "private", "target") for part in root.parts), "fresh stable refusal root required")
    release_platform = cli_host_platform()
    component_platform = cli_component_platform(release_platform)

    def qualify(support, metadata_archive, did_manifest, old=False):
        """Admit one release's source-Home-shaped support before any signing."""
        support = support.resolve()
        qualified = cli_json(support / "components.json")
        native_names = tuple(name for name in CLI_NATIVE_SETUP
                             if not old or name not in CLI_OPTIONAL_ON_PREVIOUS or name in qualified["external"])
        setup_components = tuple(name for name in CLI_SETUP_COMPONENTS
                                 if not old or name not in CLI_OPTIONAL_ON_PREVIOUS or name in qualified["external"])
        former = tuple(name for name in CLI_PREVIOUS_ONLY if old and name in qualified["external"])
        native_names, setup_components = native_names + former, setup_components + former + tuple(
            name for name in CLI_PREVIOUS_PAGES if old and name in qualified["external"])
        capsules, paths = {}, []
        for name in CLI_PACKED:
            if name not in setup_components:
                continue
            entry, found, localhost_descriptor = cli_qualified_home(support, component_platform, name, old)
            capsules[name] = entry
            paths.extend(found)
        info = cli_localhost_metadata_info(localhost_descriptor, component_platform)
        raw, files_ = None, {}
        if info is not None:
            need(metadata_archive is not None, "qualified localhost metadata archive input is required")
            metadata = metadata_archive.lstat()
            need(stat.S_ISREG(metadata.st_mode) and metadata.st_nlink == 1 and metadata.st_uid == os.geteuid()
                 and not metadata.st_mode & 0o022 and metadata.st_size == info["size"],
                 "qualified localhost metadata archive custody or size differs")
            raw = metadata_archive.read_bytes()
            files_ = cli_localhost_metadata_files(raw, info)
            if info.get("cid"):
                cli_metadata_cid(info["cid"], raw)
        else:
            need(metadata_archive is None, "localhost metadata archive input has no source descriptor")
            if not old:  # a source Home has no archive of it, and every release has
                row, raw = cli_localhost_metadata(component_platform)
                localhost_descriptor = {**localhost_descriptor, "capsule_metadata": row}
                info = cli_localhost_metadata_info(localhost_descriptor, component_platform)
                files_ = cli_localhost_metadata_files(raw, info)
        for path in (support / "bin" / name for name in native_names):
            need(path.is_file() and not path.is_symlink(), "built refusal input is unavailable")
        did_manifest_bytes = None
        if "did-provider" in native_names:
            need(did_manifest is not None and did_manifest.is_file() and not did_manifest.is_symlink(),
                 "qualified DID helper manifest is unavailable")
            did_manifest_bytes = did_manifest.read_bytes()
            did = json.loads(did_manifest_bytes)
            need(did.get("name") == "did-provider" and did.get("authority")
                 and did.get("provides") == qualified["external"]["did-provider"]["provider_runtime"]["provides"],
                 "qualified DID helper manifest differs from its runtime row")
        size = (sum((support / "bin" / name).stat().st_size for name in native_names) + sum(path.stat().st_size for path in paths)
                + sum(len(data) for data, _ in files_.values()) + len(raw or b"") + len(did_manifest_bytes or b""))
        return {"support": support, "qualified": qualified, "capsules": capsules, "paths": paths,
                "did_manifest": did_manifest_bytes, "native_names": native_names, "setup_components": setup_components,
                "localhost": localhost_descriptor, "metadata_info": info, "metadata_raw": raw, "metadata_files": files_, "bytes": size}

    source_did_manifest = Path(__file__).resolve().parents[1] / "capsules/did-provider/capsule.json" if CLI_DID_SETUP else None
    sets = {"new": qualify(support_home, localhost_metadata, source_did_manifest)}
    pin = cli_previous_pin()
    old_version = pin["version"]
    engine_recovery = cli_engine_recovery_needed(release_platform, old_version)
    new_version = cli_next_version(old_version, target_version)
    system_version = cli_advance_version(new_version)
    published = cli_previous_release(previous / "release.json", pin)
    previous_metadata = previous / CLI_LOCALHOST_METADATA
    old_did_manifest = previous / "support/capsules/did-provider/capsule.json" if CLI_DID_SETUP else None
    sets["old"] = qualify(previous / "support", previous_metadata if previous_metadata.exists() else None, old_did_manifest, old=True)
    for path in (runtime, next_runtime, system_runtime, build_receipt, previous / "install.sh", previous / "components.json",
                 *filter(None, (never_ready_runtime, bundle_cid))):
        need(path.is_file() and not path.is_symlink(), "built refusal input is unavailable")
    need(release_platform in published["platforms"]
         and digest(runtime) == published["platforms"][release_platform]["binary"]["sha256"]
         and digest(previous / "components.json") == published["platforms"][release_platform]["components"]["sha256"],
         "old Runtime or components differ from the pinned release")
    disk = shutil.disk_usage(root.parent)
    # Two Runtime copies plus their CID blocks, both releases' support, package copies
    # and eight isolated installed Homes fit within this conservative bound.
    growth = 12 * (2 * runtime.stat().st_size + next_runtime.stat().st_size + system_runtime.stat().st_size
                   + sum(value["bytes"] for value in sets.values()))
    need(disk.free >= growth, "refusal generation needs more free disk space than the volume has")
    root.mkdir(mode=0o700)
    scratch = root / "generator"
    scratch.mkdir(mode=0o700)
    source = local_source or {key: subprocess.check_output(["git", "rev-parse", ref], text=True).strip()
              for key, ref in (("commit", "HEAD"), ("tree", "HEAD^{tree}"))}
    manifest = {"schema": "elastos.update-hop.fixture/v1", "mode": CLI_MODE,
                "target_version": new_version,
                "proof_scope": "local-rehearsal" if local_rehearsal is not None else "ci-rehearsal", "proof_kind": "real-runtime",
                "approval": CLI_APPROVAL,
                "reference": local_rehearsal if local_rehearsal is not None else "ci-rehearsal:" + os.environ["GITHUB_RUN_ID"] + ":" + os.environ["GITHUB_RUN_ATTEMPT"],
                "source": source, "channel": "canary", "platform": release_platform,
                "files": {}, "publications": {}, "holder": {"files": {}, "content": {}},
                "selectors": {name: {"positive": positive, "refusals": list(CLI_REFUSALS)}
                              for name, positive in (("m1-install", "old"), ("m2-discovery", "new"))}}

    def add(name, content, mode=0o600):
        relative = "payload/" + name
        path = cli_path(root, relative)
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        # The new support set re-adds the Kubo just run; Linux can refuse writes into an
        # executable for a moment after it exits (ETXTBSY), so replace it instead.
        path.unlink(missing_ok=True)
        if isinstance(content, Path):
            shutil.copyfile(content, path)
        elif isinstance(content, dict):
            write(path, content)
        else:
            path.write_bytes(content)
        path.chmod(mode)
        manifest["files"][relative] = {"bytes": path.stat().st_size, "sha256": digest(path), "mode": mode}
        return relative

    runtime_relative = add("elastos", runtime, 0o755)
    next_relative = add("elastos-next", next_runtime, 0o755)
    system_relative = add("elastos-system", system_runtime, 0o755)
    never_ready_relative = add("elastos-" + CLI_NEVER_READY, never_ready_runtime, 0o755) if never_ready_runtime else None
    manifest["build"] = add("build.json", build_receipt)
    runtime_copy, next_copy, system_copy = root / runtime_relative, root / next_relative, root / system_relative
    kubo_relative = add("kubo", support_home / "bin/kubo", 0o755)
    env = cli_environment(scratch)
    env["IPFS_PATH"] = str(scratch / "ipfs-repo")

    def execute(argv, payload=None):
        proc = subprocess.run(argv, input=payload, capture_output=True, env=env, timeout=120, check=False)
        need(proc.returncode == 0, "disposable fixture command failed")
        return proc.stdout

    def sign(payload, domain, key):
        # This source signs; the published old Runtime only has to verify.
        canonical = json.dumps(payload, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False).encode()
        reply = json.loads(execute([str(next_copy), "sign-payload", "--domain", domain, "--key", str(key)], canonical))
        return {"payload": payload, "signature": reply["signature"], "signer_did": reply["signer_did"]}

    def content(relative, raw=False):
        cid = execute([str(root / kubo_relative), "add", "--offline", "-Q", "--cid-version=1",
                       "--raw-leaves=" + str(raw).lower(), str(root / relative)]).decode().strip()
        manifest["files"][relative]["cid"] = cid
        manifest["holder"]["content"][cid] = relative
        return cid

    def raw_contents(relatives):
        need(len(set(relatives)) == len(relatives), "a support file was added twice")
        cids = cli_raw_contents(execute, root / kubo_relative, scratch, [root / relative for relative in relatives])
        for relative, cid in zip(relatives, cids):
            manifest["files"][relative]["cid"] = cid
            manifest["holder"]["content"][cid] = relative

    def package_support(prefix, current, catalogue):
        """Package one release's qualified support and the components.json that binds it."""
        support = current["support"]
        native = {name: add(prefix + name, support / "bin" / name, 0o755) for name in current["native_names"]}
        mapping = {"bin/" + name: relative for name, relative in native.items()}
        for relative in native.values():
            content(relative)
        supported = []
        for path in current["paths"]:
            target = path.relative_to(support).as_posix()
            if path.name in CLI_HOME_CACHE:
                continue
            relative = add(prefix + "home-support/" + target, path)
            supported.append(relative)
            mapping[target] = relative
        if current.get("connector"):
            mapping[CLI_CONNECTOR] = add(prefix + "home-support/" + CLI_CONNECTOR, current["connector"])
            supported.append(mapping[CLI_CONNECTOR])
        if current["did_manifest"] is not None:
            target = "capsules/did-provider/capsule.json"
            relative = add(prefix + "home-support/" + target, current["did_manifest"])
            supported.append(relative)
            mapping[target] = relative
        raw_contents(supported)
        capsules, archives, external = dict(current["capsules"]), {}, {}
        for name in capsules:
            archive = add(prefix + name + ".tar.gz", cli_home_archive(root, manifest, mapping, name))
            content(archive)
            archives[name + ".tar.gz"] = archive
            binding = manifest["files"][archive]
            capsules[name] = {**capsules[name], "cid": binding["cid"],
                              "sha256": "sha256:" + binding["sha256"], "size": binding["bytes"]}
            external[name] = {"install_path": "capsules/" + name, "platforms": {component_platform: {
                "release_path": name + ".tar.gz", "extract_path": name, "install_path": "capsules/" + name,
                "cid": binding["cid"], "checksum": "sha256:" + binding["sha256"], "size": binding["bytes"]}}}
            if "agent_app" in current["qualified"]["external"][name]:
                external[name]["agent_app"] = current["qualified"]["external"][name]["agent_app"]
        for name in ("ipfs-provider", "kubo", *CLI_DATA_PROVIDERS, *CLI_NATIVE_OPTIONAL, *CLI_PROTECTED_PROVIDERS, *CLI_PREVIOUS_ONLY):
            if name not in native:
                continue
            relative = native[name]
            descriptor = current["qualified"]["external"][name]
            if name != "kubo":
                need(descriptor["platforms"][component_platform]["checksum"] == "sha256:" + manifest["files"][relative]["sha256"], "built support checksum differs")
            # Source-home verifies Kubo's archive pin. The disposable package pins
            # the installed executable bytes and exposes only local Carrier content.
            external[name] = {"install_path": "bin/" + name, "platforms": {component_platform: {
                "checksum": "sha256:" + manifest["files"][relative]["sha256"],
                "cid": manifest["files"][relative]["cid"],
                "size": manifest["files"][relative]["bytes"], "install_path": "bin/" + name,
                "release_path": name}}}
            if "provider_runtime" in descriptor:
                external[name]["provider_runtime"] = descriptor["provider_runtime"]
            if not prefix and name in CLI_MANIFEST_PROVIDERS:
                folder = "capsules/" + name
                for file in ("capsule.json", *(f"icons/icon-{size}.png" for size in (32, 64, 128, 256))):
                    target = folder + "/" + file
                    mapping[target] = add("home-support/" + target, Path(__file__).resolve().parents[1] / target)
                    content(mapping[target], raw=True)
                artifact = name + ".tar.gz"
                archives[artifact] = add(artifact, cli_home_archive(root, manifest, mapping, name))
                cid = content(archives[artifact])
                binding = manifest["files"][archives[artifact]]
                external[name]["capsule_metadata"] = {"install_path": folder, "platforms": {component_platform: {
                    "release_path": artifact, "extract_path": name, "install_path": folder, "cid": cid,
                    "checksum": "sha256:" + binding["sha256"], "size": binding["bytes"]}}}
        # Preserve the qualified source descriptor and add the fixture CID pin.
        localhost = manifest["files"][native["localhost-provider"]]
        external["localhost-provider"] = {**current["localhost"], "platforms": {component_platform: {
            "install_path": "bin/localhost-provider", "checksum": "sha256:" + localhost["sha256"],
            "size": localhost["bytes"], "cid": localhost["cid"], "release_path": "localhost-provider"}}}
        setup = {"artifacts": {**archives, **native}}
        if current["metadata_info"] is not None:
            metadata_relative = add(prefix + CLI_LOCALHOST_METADATA, current["metadata_raw"])
            metadata_cid = content(metadata_relative)
            cli_metadata_cid(metadata_cid, current["metadata_raw"])
            external["localhost-provider"]["capsule_metadata"] = json.loads(json.dumps(current["localhost"]["capsule_metadata"]))
            cli_localhost_metadata_info(external["localhost-provider"], component_platform)["cid"] = metadata_cid
            supported = []
            for target, (raw, mode) in sorted(current["metadata_files"].items()):
                relative = add(prefix + "localhost-metadata/" + target, raw, mode)
                supported.append(relative)
                mapping[target] = relative
            raw_contents(supported)
            setup["artifacts"][CLI_LOCALHOST_METADATA] = metadata_relative
            setup["localhost_metadata"] = {"artifact": CLI_LOCALHOST_METADATA, "files": sorted(current["metadata_files"])}
        # Like the release, list custody-provider outside the Home profile. Its
        # bytes are pinned but never served or installed: Home must start without it (#238).
        custody = support / "bin/custody-provider"
        custody_cid = execute([str(root / kubo_relative), "add", "--offline", "-Q", "--only-hash",
                               "--cid-version=1", str(custody)]).decode().strip()
        external["custody-provider"] = {**current["qualified"]["external"]["custody-provider"], "platforms": {component_platform: {
            "release_path": "custody-provider", "install_path": "bin/custody-provider", "cid": custody_cid,
            "checksum": "sha256:" + digest(custody), "size": custody.stat().st_size}}}
        if CLI_CONTENT:
            for name in ("custody-provider", *CLI_CONTENT_BESIDE):
                relative = add(prefix + name, support / "bin" / name, 0o755)
                descriptor = current["qualified"]["external"][name]
                binding = manifest["files"][relative]
                need(descriptor["platforms"][component_platform]["checksum"] == "sha256:" + binding["sha256"],
                     "built content helper checksum differs")
                setup["artifacts"][name] = relative
                external[name] = {**descriptor, "platforms": {component_platform: {
                    "release_path": name, "install_path": "bin/" + name, "cid": content(relative),
                    "checksum": "sha256:" + binding["sha256"], "size": binding["bytes"]}}}
            relative = add(prefix + CLI_MEDIA_TOOLS, cli_capsule_archive(Path(CLI_CONTENT), "media-tools")[1])
            binding = manifest["files"][relative]
            setup["artifacts"][CLI_MEDIA_TOOLS] = relative
            external["media-tools"] = {"install_path": "tools/media-tools", "platforms": {component_platform: {
                "release_path": CLI_MEDIA_TOOLS, "install_path": "tools/media-tools", "extract_path": "media-tools",
                "cid": content(relative), "checksum": "sha256:" + binding["sha256"], "size": binding["bytes"]}}}
        # Only the recovery Home asks setup for the engine. All ordinary updates
        # still start without one, as on a computer that has never run a model.
        if engine_recovery:
            if prefix:
                engine = cli_json(previous / "components.json")["external"]["llama-server"]
                info = cli_platform_entry(engine, component_platform)
                archive = previous / CLI_ENGINE_ARCHIVE
            else:
                engine = cli_json(Path(__file__).resolve().parents[1] / "components.json")["external"]["llama-server"]
                info = cli_engine_package(scratch)
                archive = scratch / info["release_path"]
            relative = add(prefix + CLI_ENGINE_ARCHIVE, archive)
            setup["artifacts"][CLI_ENGINE_ARCHIVE] = relative
            need("sha256:" + manifest["files"][relative]["sha256"] == info["checksum"], "engine archive differs")
            row = {key: info[key] for key in ("release_path", "install_path", "extract_path", "binary_path",
                                              "checksum", "size", "executable_checksum", "files_checksum") if key in info}
            external["llama-server"] = {"version": engine["version"], "platforms": {component_platform: {
                **row, "cid": content(relative)}}}
        # As releases publish (release-platform-input.py): an empty capsules map; web capsules
        # are external archives. A capsules entry makes `update` evict capsules/<name> after
        # refreshing it, which no released Home does.
        component_manifest = {"schema": "elastos.components/v1", "capsules": {}, "external": external,
                         "profiles": {"home": {"description": "Qualified fixture Home", "components": list(current["setup_components"])}},
                         "model_catalog": {"head_cid": manifest["files"][catalogue]["cid"], "publisher_dids": [manifest["signer_did"]]}}
        if not prefix:
            artifact_paths = {**setup["artifacts"], "custody-provider": custody}
            component_manifest = fixture_records.bind(component_manifest,
                lambda path: Path(artifact_paths[path]).read_bytes() if Path(artifact_paths[path]).is_absolute()
                else (root / artifact_paths[path]).read_bytes(), helper)
        components = add(prefix + "components.json", component_manifest)
        content(components)
        if not prefix:
            value = cli_json(root / components)
            value["external"][CLI_FUTURE_COMPONENT] = {"install_path": "tools/" + CLI_FUTURE_COMPONENT,
                                                       "platforms": {component_platform: {"strategy": CLI_FUTURE_KIND}}}
            future = add(CLI_INSTALLER_CASE + "/components.json", value)
            content(future)
            manifest["future_components"] = future
        return {"components": components, "setup": setup, "support": mapping,
                "qualified_capsules": add(prefix + "qualified-capsules.json", capsules)}

    def stamp(installer):
        need(installer.count('__MAINTAINER_DID__') == 1 and installer.count('__HEAD_CID__') == 1, "installer stamp placeholders differ")
        return installer.replace('__MAINTAINER_DID__', manifest["signer_did"]).replace('__HEAD_CID__', '').encode()

    try:
        keys = [scratch / (name + ".key") for name in ("approved", "other")]
        for key in keys:
            key.write_text(os.urandom(32).hex())
            key.chmod(0o600)
        execute([str(root / kubo_relative), "init", "--profile=test"])
        capsule = cli_model_fixture_capsule()
        model_bytes = {"capsule.json": json.dumps(capsule, sort_keys=True, separators=(",", ":")).encode(),
                       "weights.gguf": b"GGUF synthetic fixture metadata only; no inference model.\n",
                       "LICENSE": b"Synthetic fixture bytes licensed under Apache-2.0.\n",
                       "LICENSE.base": b"Synthetic base fixture bytes licensed under Apache-2.0.\n",
                       "PROVENANCE.md": b"Owned local rehearsal fixture bytes only. No downloaded weights or inference claim.\n" if local_rehearsal is not None
                                        else b"Owned CI fixture bytes only. No downloaded weights or inference claim.\n"}
        model_mapping = {name: add("model-fixture/" + name, raw) for name, raw in sorted(model_bytes.items())}
        for relative in model_mapping.values():
            content(relative, raw=True)
        package_bytes = io.BytesIO()
        with tarfile.open(fileobj=package_bytes, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for name, raw in sorted(model_bytes.items()):
                member = tarfile.TarInfo(name)
                member.size, member.mode, member.mtime = len(raw), 0o600, 1
                archive.addfile(member, io.BytesIO(raw))
        package = add("model-fixture.tar", package_bytes.getvalue())
        package_cid = content(package)
        manifest["model_fixture"] = {"package": package, "files": model_mapping}
        catalogue_envelope = sign({"schema": "elastos.model.catalog/v1", "published_at": 1, "expires_at": None,
            "entries": [{"cid": package_cid, "capsule_manifest": capsule,
                         "object_manifest": cli_model_fixture_object(manifest, model_mapping)}]}, "elastos.model.catalog.v1", keys[0])
        manifest["signer_did"] = catalogue_envelope["signer_did"]
        catalogue = add("catalogue.json", catalogue_envelope)
        content(catalogue, raw=True)
        opener = add("home-opener", Path("/usr/bin/true"), 0o700)
        content(opener)
        fixture_records = fixture_records_module()
        helper = fixture_records.stage_bundle_helper(bundle_cid) if bundle_cid else fixture_records.bundle_helper()
        sets["new"]["connector"] = cli_release_connector(sets["new"]["support"], sets["old"]["support"], scratch)
        new = package_support("", sets["new"], catalogue)
        old = package_support("previous/", sets["old"], catalogue)
        manifest["setup"], manifest["qualified_capsules"] = new["setup"], new["qualified_capsules"]
        # The old side is the published release: its Runtime, its Home support bytes and
        # the installer of its signed source, stamped with this fixture's disposable signer.
        manifest["previous"] = {"release": add("previous/release.json", previous / "release.json"),
                                "published_components": add("previous/published-components.json", previous / "components.json"),
                                "installer": add("previous/install.sh", stamp((previous / "install.sh").read_text())),
                                "components": old["components"], "setup": old["setup"], "support": old["support"],
                                "qualified_capsules": old["qualified_capsules"]}
        content(runtime_relative)
        content(next_relative)
        content(system_relative)
        if never_ready_relative:
            content(never_ready_relative)
            manifest[CLI_NEVER_READY] = {**cli_json(root / manifest["build"])[CLI_NEVER_READY],
                                         "binary_sha256": manifest["files"][never_ready_relative]["sha256"]}
        need(execute([str(runtime_copy), "--version"]).decode() == "elastos " + old_version + "\n", "old Runtime must be the pinned release")
        need(execute([str(next_copy), "--version"]).decode() == "elastos " + new_version + "\n", "next Runtime must be a real compiled next release")
        need(execute([str(system_copy), "--version"]).decode() == "elastos " + system_version + "\n", "System Runtime must be a real compiled later release")
        build = cli_json(root / manifest["build"])
        cli_check_build_versions(build, new_version, old_version)
        need(build["status"] == "passed" and build["cleanup"]["passed"] and build["source"] == source, "hop build receipt differs")
        need(build.get("proof_scope", "ci-rehearsal") == manifest["proof_scope"], "hop build proof scope differs")
        if local_rehearsal is not None:
            need(build.get("reference") == local_rehearsal, "local hop build reference differs")
        else:
            build_reference = build.get("reference", "")
            need(isinstance(build_reference, str) and not build_reference.startswith("local-rehearsal:"),
                 "local build requires its explicit selector")
        for name, relative, version, binary_source in (("old", runtime_relative, old_version, published["source"]),
                                                        ("new", next_relative, new_version, source),
                                                        ("next", system_relative, system_version, source)):
            need(build[name]["sha256"] == manifest["files"][relative]["sha256"] and build[name]["version"] == version
                 and build[name]["source"] == binary_source, "hop build Runtime binding differs")
            manifest[name] = {"version": version, "source": binary_source, "binary_sha256": build[name]["sha256"],
                              "version_environment": build[name]["version_environment"]}
        tampered = add("tampered-elastos", runtime_copy, 0o755)
        with (root / tampered).open("ab") as stream:
            stream.write(b"disposable refusal bytes")
        manifest["files"][tampered].update(bytes=(root / tampered).stat().st_size, sha256=digest(root / tampered))
        content(tampered)

        def binding(relative):
            item = manifest["files"][relative]
            return {"cid": item["cid"], "sha256": item["sha256"], "size": item["bytes"]}

        for phase in (*CLI_PHASES, CLI_SYSTEM_PHASE, *([CLI_NEVER_READY] if never_ready_relative else [])):
            binary_relative = {CLI_NEVER_READY: never_ready_relative, "tampered-binary": tampered, "old": runtime_relative, "wrong-version": runtime_relative,
                               CLI_SYSTEM_PHASE: system_relative, CLI_INSTALLER_CASE: system_relative}.get(phase, next_relative)
            binary_binding = binding(binary_relative)
            if phase == "tampered-binary":
                binary_binding["sha256"] = manifest["files"][runtime_relative]["sha256"]
            phase_platform = manifest["platform"]
            if phase == "wrong-platform":
                phase_platform = cli_other_architecture(phase_platform)
            version = cli_phase_version(manifest, phase)
            components = old["components"] if phase == "old" else new["components"]
            if phase == CLI_INSTALLER_CASE:
                components = manifest.pop("future_components")
            # Home's System check requires the signed source; the change note lets
            # the installed journey tell each offered publication apart.
            release_payload = {"schema": "elastos.release/v1", "channel": "canary", "version": version,
                               "source": manifest["old" if phase == "old" else "new"]["source"], "changes": ["Fixture " + phase],
                               "platforms": {phase_platform: {"binary": binary_binding, "components": binding(components)}}}
            if phase != "old":
                release_payload.update(fixture_records.release_fields(cli_json(root / components), version,
                    lambda payload, domain: sign(payload, domain, keys[phase == "wrong-signer-release"])))
            release = add(phase + "/release.json", sign(release_payload, "elastos.release.v1", keys[phase == "wrong-signer-release"]))
            content(release)
            head_payload = {"schema": "elastos.release.head/v1", "channel": "canary", "version": version,
                            "latest_release_cid": manifest["files"][release]["cid"], "release_sha256": digest(root / release), "updated_at": 1}
            head = add(phase + "/head.json", sign(head_payload, "elastos.release.head.v1", keys[phase == "wrong-signer-head"]))
            content(head)
            receipt = add(phase + "/receipt.json", {"last_head_cid": manifest["files"][head]["cid"], "last_release_cid": manifest["files"][release]["cid"]})
            manifest["publications"][phase] = {"head": head, "release": release, "receipt": receipt, "binary": binary_relative, "components": components, "catalogue": catalogue}
        unsigned = manifest["publications"]["old"].copy()
        for key in ("release", "head"):
            unsigned[key] = add(CLI_UNSIGNED_ROLLBACK + "/" + key + ".json", cli_unsigned_envelope(root, manifest, unsigned, key))
            content(unsigned[key])
        unsigned["receipt"] = add(CLI_UNSIGNED_ROLLBACK + "/receipt.json",
                                  {"last_" + key + "_cid": manifest["files"][unsigned[key]]["cid"] for key in ("head", "release")})
        manifest["publications"][CLI_UNSIGNED_ROLLBACK] = unsigned
        manifest["installer"] = add("install.sh", stamp(Path(__file__).with_name("install.sh").read_text()))
        # This source serves the hop, as the seed serves releases it did not build.
        manifest["holder"]["files"] = {".local/bin/elastos": next_relative, CLI_DATA + "/components.json": new["components"],
                                       CLI_DATA + "/bin/ipfs-provider": new["support"]["bin/ipfs-provider"],
                                       CLI_DATA + "/bin/kubo": new["support"]["bin/kubo"],
                                       # Its Home starts ipfs-provider only from the folder that setup makes of the release.
                                       **{CLI_DATA + "/" + target: relative for target, relative in new["support"].items()
                                          if target.startswith("capsules/ipfs-provider/")}}
        archive = new["setup"]["artifacts"]["ipfs-provider.tar.gz"]
        packed = manifest["files"][archive]
        manifest["holder"]["files"][CLI_DATA + "/capsules/.archives/" + packed["sha256"]] = archive
        for name, value in zip(CLI_HOME_CACHE, (packed["cid"], packed["sha256"])):
            manifest["holder"]["files"][CLI_DATA + "/capsules/ipfs-provider/" + name] = add("holder/" + name, (value + "\n").encode())
        for folder in ("blocks", "datastore"):
            for path in sorted((scratch / "ipfs-repo" / folder).rglob("*")):
                if path.is_file():
                    relative = str(path.relative_to(scratch / "ipfs-repo"))
                    manifest["holder"]["files"][CLI_DATA + "/ipfs-repo/" + relative] = add("repository/" + relative, path)
        # An app staged before the update: the signed app under another name. The
        # built Runtime names it, and the signature covers that name's bare bytes.
        # Home itself wraps its recovery key and its wallet key after cutover.
        _, _, revocations, agents, store = CLI_V3_DATA
        folder = scratch / "earlier-app"
        shutil.copytree(CLI_SIGNED_APP, folder)
        described = cli_json(folder / "capsule.json")
        write(folder / "capsule.json", {**described, "name": "earlier-app"})
        cid = json.loads(execute([str(next_copy), "stage-bundle", str(folder)]))["cid"]
        signature = json.loads(execute([str(next_copy), "sign-payload", "--domain", "elastos.capsule.bundle.v1",
                                        "--key", str(keys[0])], cid.encode()))
        staged = {f"{store}/{cid}/{path.name}": add("consumer/earlier-app/" + path.name, path)
                  for path in sorted(folder.iterdir())}
        staged[f"{store}/{cid}.sig.json"] = add("consumer/earlier-app.sig.json", {
            "schema": "elastos.capsule.bundle-signature/v1", "cid": cid, **signature})
        manifest["consumer"] = {"files": {"config/fixture.json": add("consumer/config.json", {"owner": "isolated local rehearsal" if local_rehearsal is not None else "isolated CI refusal test"}),
                                           # The wallet provider reads this key at every start; it never writes a key it can read.
                                           CLI_OPEN_WALLET_KEY: add("consumer/wallet-key.hex", (secrets.token_hex(32) + "\n").encode()),
                                           revocations: add("consumer/bundle-revocations.json", {
                                               "schema": "elastos.capsule.revocation-store/v1", "revocations": []}),
                                           agents: add("consumer/agent-records.json", {
                                               "schema": "elastos.agent.records/v1", "sequence": 1, "enabled": None, "agents": []}),
                                           **staged,
                                           "state/sentinel": add("consumer/state", b"preserve user data"),
                                           "capsules/sentinel/data": add("consumer/support", b"preserve support"),
                                           CLI_OPENER: opener, **new["support"]}}
        # Installs, setup and the initial Home start on the published release.
        manifest["initial_home"] = {"entrypoint": "capsules/home/browser/index.html", "files": sorted({*old["support"], CLI_OPENER})}
        # Release support changes with each update; cli_verify_setup_support checks it per release.
        manifest["preserve"] = {"config": ["config"], "data": ["state"], "support": ["capsules/sentinel", "fixture-tools"]}
        if local_rehearsal is not None:
            need(cli_local_rehearsal(local_rehearsal) == source, "local hop source changed during generation")
        write(root / "manifest.json", manifest)
        config = {"schema": manifest["schema"], "mode": CLI_MODE, "root": str(root),
                  "immutable": {"reference": manifest["reference"], "manifest": "manifest.json", "sha256": digest(root / "manifest.json")}}
        write(root / "fixture.json", config)
        return {"status": "generated", "proof_scope": manifest["proof_scope"], "reference": manifest["reference"], "manifest_sha256": config["immutable"]["sha256"],
                "source": source, "signer_did": manifest["signer_did"], "previous_release": pin["version"], "keys_removed": True}
    finally:
        shutil.rmtree(scratch)


def cli_census():
    proc = subprocess.run(["/bin/ps", "-axo", "pid=,ppid=,pgid=,command="],
                          capture_output=True, timeout=5, check=True)
    rows = []
    for line in proc.stdout.decode(errors="replace").splitlines():
        fields = line.strip().split(None, 3)
        if len(fields) == 4:
            rows.append({"pid": int(fields[0]), "parent": int(fields[1]),
                         "group": int(fields[2]), "command": fields[3]})
    return rows


def cli_descendant_pids(rows, roots):
    """Find the host's process tree across provider-owned process groups."""
    children = {}
    for row in rows:
        children.setdefault(row["parent"], []).append(row["pid"])
    seen = set(roots)
    pending = list(seen)
    descendants = set()
    while pending:
        for pid in children.get(pending.pop(), ()):
            if pid not in seen:
                seen.add(pid)
                descendants.add(pid)
                pending.append(pid)
    return descendants


class CliProcesses:
    def __init__(self, output):
        self.output, self.processes, self.roots = output, [], {}
        self.providers = {}
        self.ended = []
    def spawn(self, argv, env, cwd, label, umask=-1):
        """umask applies only in the child (Popen sets it after fork); the observer keeps its own.
        The child has the two output files for itself. The observer closes its side at once: it starts more than 120
        programs, and a Mac lets one process hold 256 files."""
        with (self.output / (label + ".stdout")).open("wb") as stdout, (self.output / (label + ".stderr")).open("wb") as stderr:
            proc = subprocess.Popen(argv, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                                    stdout=stdout, stderr=stderr, start_new_session=True, umask=umask)
        proc.label = label
        self.processes.append(proc)
        identity = self.process_identity(proc.pid)
        if identity is not None:
            self.providers[proc.pid] = identity["start"]
        return proc

    def process_identity(self, pid):
        """Ended, zombie and inaccessible processes have no usable fixture identity."""
        try:
            identity = cli_process_identity(pid)
        except (ValueError, ProcessLookupError, PermissionError):
            identity = None
        if identity is None:
            self.ended.append({"pid": pid, "reason": "gone, zombie or not owned"})
        return identity

    def signal_process(self, pid, sig, start=None, group=False):
        """Recheck the kernel birth signature immediately before each signal."""
        expected = self.providers.get(pid) if start is None else start
        identity = self.process_identity(pid)
        if identity is None:
            return False
        if expected is None or identity["start"] != expected:
            self.ended.append({"pid": pid, "reason": "process identity changed"})
            return False
        need(pid > 1 and pid != os.getpid() and (not group or identity["group"] != os.getpgrp()),
             "cleanup reached observer process")
        if group and identity["group"] != pid:
            return False
        try:
            if group:
                os.killpg(pid, sig)
            else:
                os.kill(pid, sig)
            return True
        except ProcessLookupError:
            return False

    def command(self, argv, env, cwd, label, timeout=90, umask=-1):
        started = time.monotonic()
        proc = self.spawn(argv, env, cwd, label, umask)
        timed_out = False
        try:
            code = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
            self.signal_process(proc.pid, signal.SIGKILL, group=True)
            proc.wait(timeout=5)
            code = 124
        return {"exit": code, "timed_out": timed_out, "pid": proc.pid, "elapsed_ms": round((time.monotonic() - started) * 1000),
                "stdout_sha256": digest(self.output / (label + ".stdout")),
                "stderr_sha256": digest(self.output / (label + ".stderr"))}

    def text(self, label, stream="stdout"):
        return (self.output / (label + "." + stream)).read_text(errors="replace")

    def observe_providers(self, host_pid):
        """Record the kernel identities of a live host's descendant processes so a later
        cleanup still owns them after the host itself has already exited."""
        if self.process_identity(host_pid) is None:
            return
        rows = cli_census()
        descendants = cli_descendant_pids(rows, {host_pid})
        for row in rows:
            if row["pid"] in descendants and row["pid"] not in self.providers:
                identity = self.process_identity(row["pid"])
                if identity is not None:
                    self.providers[row["pid"]] = identity["start"]

    def gateway_groups(self, home, errors):
        """Read this fixture's gateway records, including children orphaned before observation."""
        data = home / CLI_DATA
        directory = data / "gateway-owned-runtimes"
        for path in directory.rglob("*.json"):
            try:
                inside(self.output / "homes", path.relative_to(self.output / "homes"))
                record = cli_private_json(path, limit=64 * 1024)
                need(isinstance(record, dict) and set(record) == {"pid", "process_start", "coords_path"},
                     "invalid gateway ownership record")
                pid, start, coords = record["pid"], record["process_start"], record["coords_path"]
                need(type(pid) is int and pid > 1 and path.name == f"{pid}.json"
                     and isinstance(start, str) and 0 < len(start) <= 256
                     and isinstance(coords, str) and Path(coords).is_absolute()
                     and ".." not in Path(coords).parts and Path(coords).is_relative_to(data),
                     "invalid gateway ownership identity")
                yield pid, start
            except FileNotFoundError:
                continue  # The controller can retire a record during shutdown.
            except (OSError, ValueError) as error:
                errors.append(cli_safe_error(error))

    def cleanup(self, failed_homes=()):
        runs_installed = runpy.run_path(str(Path(__file__).with_name("holder-canary-fixture.py")))["runs_installed"]
        errors, owned = [], []
        retained = {}
        def signature(row):
            # Parent changes when a host exits; the admitted process stays owned.
            return (row["pid"], row["group"], row["command"])
        def census():
            live_groups = {proc.pid for proc in self.processes if proc.poll() is None}
            historical = {proc.pid for proc in self.processes}
            gateway_groups = {entry for home in failed_homes for entry in self.gateway_groups(home, errors)}
            rows = cli_census()
            descendants = cli_descendant_pids(rows, live_groups)
            verified_groups = set(live_groups)
            verified_pids = set()
            identities = {}
            for row in rows:
                identity = self.process_identity(row["pid"])
                expected = self.providers.get(row["pid"], retained.get(row["pid"], (None, None))[1])
                if identity is None or (expected is not None and identity["start"] != expected):
                    if identity is not None:
                        self.ended.append({"pid": row["pid"], "reason": "process identity changed"})
                    continue
                identities[row["pid"]] = identity
                root = next((path for path in self.roots if row["command"] == path or row["command"].startswith(path + " ")), None)
                if root is None and (row["pid"] in descendants or retained.get(row["pid"], (None, None))[0] == signature(row)):
                    # Native providers exec the checked descriptor through
                    # /proc/self/fd/N, so argv[0] does not name the installed file.
                    try:
                        executable = os.readlink(Path("/proc") / str(row["pid"]) / "exe")
                    except OSError as error:
                        if error.errno not in (errno.ENOENT, errno.ESRCH):
                            raise
                    else:
                        root = next((path for path in self.roots if runs_installed(executable, path)), None)
                if root:
                    need(digest(root) in self.roots[root], "cleanup executable hash differs")
                    verified_groups.add(row["group"])
                    verified_pids.add(row["pid"])
                elif (row["group"] == row["pid"] == identity["group"]
                      and (row["pid"], identity["start"]) in gateway_groups):
                    verified_groups.add(row["group"])
                    verified_pids.add(row["pid"])
                elif row["pid"] in self.providers:
                    # The host exited before cleanup started, so ancestry can no longer
                    # verify this pid; the recorded start-time identity still separates
                    # the registered provider from an unrelated process on a reused pid.
                    identity = identities[row["pid"]]
                    if identity["start"] == self.providers[row["pid"]]:
                        verified_groups.add(row["group"])
                        verified_pids.add(row["pid"])
            owned_descendants = cli_descendant_pids(rows, live_groups | verified_pids)
            matches = []
            for row in rows:
                if row["pid"] not in identities:
                    continue
                if (row["group"] in verified_groups or row["pid"] in verified_pids
                        or row["pid"] in owned_descendants
                        or retained.get(row["pid"], (None, None))[0] == signature(row)):
                    need(row["pid"] != os.getpid() and row["group"] != os.getpgrp(), "cleanup reached observer process")
                    matches.append(row)
                    retained[row["pid"]] = (signature(row), identities[row["pid"]]["start"])
                elif row["group"] in historical:
                    raise ValueError("historical process group has unverifiable ownership")
            return matches
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                observed = census()
            except (OSError, ValueError, subprocess.SubprocessError) as error:
                errors.append(cli_safe_error(error))
                observed = []
            for proc in reversed(self.processes):
                if proc.poll() is not None:
                    continue
                try:
                    self.signal_process(proc.pid, sig, group=True)
                except ProcessLookupError:
                    pass
                except OSError as error:
                    errors.append(cli_safe_error(error))
            for row in observed:
                try:
                    start = retained[row["pid"]][1]
                    if row["pid"] == row["group"]:
                        self.signal_process(row["pid"], sig, start, group=True)
                    self.signal_process(row["pid"], sig, start)
                except (OSError, ValueError, subprocess.SubprocessError) as error:
                    errors.append(cli_safe_error(error))
            if sig == signal.SIGTERM:
                time.sleep(0.2)
        for proc in self.processes:
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                errors.append("owned process survived cleanup")
            owned.append({"label": getattr(proc, "label", ""), "pid": proc.pid, "exit": proc.returncode})
        try:
            remaining = census()
            if remaining:
                errors.append("owned fixture process remains")
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            remaining = None
            errors.append(cli_safe_error(error))
        return {"ended": self.ended, "owned_processes": owned, "remaining_pids": None if remaining is None else [row["pid"] for row in remaining], "errors": errors}


def cli_clean_output(processes, label):
    text = processes.text(label) + "\n" + processes.text(label, "stderr")
    return not re.search(r"\bERROR\b|ungraceful|endpoint[^\n]*(?:drop|closed unexpectedly)|connection lost", text, re.I)


def cli_success(processes, label, command):
    return command["exit"] == 0 and cli_clean_output(processes, label)


def cli_ci_stderr_detail(processes, manifest, label, description):
    # The immutable CI fixture uses disposable keys. Operator Runtime logs stay private.
    if manifest.get("proof_scope") != "ci-rehearsal" or not hasattr(processes, "output"):
        return ""
    stderr = processes.output / (label + ".stderr")
    try:
        with stderr.open("rb") as stream:
            stream.seek(max(0, stderr.stat().st_size - 4096))
            tail = stream.read(4096).decode(errors="replace")
        tail = cli_redact_text(tail, cli_known_secrets(processes.output)).strip()
        return "; CI " + description + " stderr: " + tail[-1024:] if tail else ""
    except OSError:
        return "; CI " + description + " diagnostic is unavailable"


def cli_not_compared(stderr, stage):
    """The browser ends also when a press or a look of the person runs out of time. Then nobody has compared what Home
    kept, and the report may not say that it is lost. Empty when the browser did compare it, or gave no such reason."""
    if not stage.startswith("data-"):
        return ""
    try:
        told = stderr.read_text(errors="replace")[-8192:]
    except OSError:
        return ""
    stopped = re.search(r"the person at a \w+ \([\w-]+\)|Timeout \d+ms exceeded", told)
    return f"nobody compared what Home kept ({stage}): the journey stopped before it, at {stopped[0]}" if stopped else ""


CLI_SECRET_KEY = re.compile(r"secret|token|passkey|credential|password|cookie|ticket|authorization|private|signature", re.I)
CLI_SECRET_TEXT = (
    (re.compile(r"\x1b\[[0-9;]*m"), ""),
    (re.compile(r"(?i)\bbearer\s+\S+"), "Bearer [redacted]"),
    (re.compile(r"(?i)(\"?[\w.-]*(?:secret|token|passkey|credential|password|cookie|ticket|authorization|signature)[\w.-]*\"?\s*[:=]\s*)"
                r"(?!Bearer \[redacted\])(\"[^\"]*\"|'[^']*'|[^\s,;&}]+)"), r'\1"[redacted]"'))


def cli_redact(value):
    """Remove attach secrets, tokens, tickets and passkey material from diagnostic copies."""
    if isinstance(value, dict):
        return {key: "[redacted]" if CLI_SECRET_KEY.search(key) else cli_redact(item) for key, item in value.items()}
    if isinstance(value, list):
        return [cli_redact(item) for item in value]
    if isinstance(value, str):
        for pattern, replacement in CLI_SECRET_TEXT:
            value = pattern.sub(replacement, value)
    return value


def cli_known_secrets(output):
    """Secret values the run's Homes hold in their small JSON records (attach secrets, tokens),
    so a copied line that carries one is dropped even when nothing names it."""
    secrets = set()

    def collect(value):
        if isinstance(value, dict):
            for key, item in value.items():
                if CLI_SECRET_KEY.search(key) and isinstance(item, str) and len(item) >= 8:
                    secrets.add(item)
                collect(item)
        elif isinstance(value, list):
            for item in value:
                collect(item)

    for directory in sorted((output / "homes").glob("*/" + CLI_DATA)):
        for path in (*directory.glob("*.json"), *directory.glob("*/*.json")):
            try:
                if path.is_file() and not path.is_symlink() and path.stat().st_size <= 256 * 1024:
                    collect(json.loads(path.read_bytes()))
            except (OSError, ValueError):
                continue
    return secrets


def cli_redact_text(text, secrets):
    return "\n".join(cli_redact(line) for line in text.splitlines() if not any(secret in line for secret in secrets))


def cli_tail(path, secrets, lines=400):
    with path.open("rb") as stream:
        stream.seek(max(0, path.stat().st_size - 1024 * 1024))
        text = stream.read().decode(errors="replace")
    return cli_redact_text("\n".join(text.splitlines()[-lines:]), secrets) + "\n"


# Controller status fields copied into diagnostics; nothing else leaves the Home.
CLI_STATUS_FIELDS = ("phase", "message", "current_version", "new_version", "id", "generation", "host_pid")


def cli_listing(directory):
    if not directory.is_dir():
        return "absent: " + str(directory) + "\n"
    rows = []
    for path in sorted(directory.iterdir()):
        info = path.lstat()
        target = " -> " + os.readlink(path) if path.is_symlink() else ""
        rows.append(f"{stat.filemode(info.st_mode)} {info.st_nlink} {info.st_uid} {info.st_size} "
                    f"{datetime.datetime.fromtimestamp(info.st_mtime, datetime.timezone.utc).isoformat()} {path.name}{target}")
    return "\n".join(rows) + "\n"


def cli_failure_diagnostics(processes, manifest, homes, stage):
    """After a failure, keep redacted controller state and log tails in results/diagnostics:
    result.json keeps only hashes of private output. Disposable rehearsal fixtures only."""
    if manifest.get("proof_scope") not in ("ci-rehearsal", "local-rehearsal") or not hasattr(processes, "output"):
        return {}
    written, errors = [], []
    destination = processes.output / "diagnostics" / stage
    secrets = cli_known_secrets(processes.output)

    def keep(name, produce):
        try:
            text = produce()
            path = destination / name
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o600)
            written.append(str(path.relative_to(processes.output)))
        except (OSError, ValueError) as error:
            errors.append(name + ": " + cli_safe_error(error))

    try:
        # Controller, Home start, System browser, Undo, apply and repeat output of this run.
        for path in sorted(processes.output.glob("*.std*")):
            if re.search(r"home-start|home-system|^undo-|^m2-apply|^m2-repeat", path.name) and path.stat().st_size:
                keep("output/" + path.name, lambda path=path: cli_tail(path, secrets))
        for home in homes:
            directory = home / CLI_DATA
            if not directory.is_dir():
                continue
            prefix = home.name + "/"
            status = directory / "update-controller/status.json"
            if status.exists():
                keep(prefix + "update-controller-status.json", lambda status=status: json.dumps(
                    {key: value for key, value in cli_private_json(status).items() if key in CLI_STATUS_FIELDS},
                    indent=2, sort_keys=True) + "\n")
            logs = sorted(path for path in directory.rglob("*.log") if path.is_file() and "ipfs-repo" not in path.parts)[:30]
            for path in logs:
                keep(prefix + "logs/" + str(path.relative_to(directory)).replace("/", "__"), lambda path=path: cli_tail(path, secrets))
            keep(prefix + "ls-bin-installation.txt",
                 lambda directory=directory: "".join("$ ls -la " + name + "\n" + cli_listing(directory / name) for name in ("bin", "installation")))
    except (OSError, ValueError) as error:
        errors.append(cli_safe_error(error))
    return {"directory": str(destination.relative_to(processes.output)), "files": written, "errors": errors}


# A Home that looks for content which the release's holder does not have asks the holder's gateway where the holder is now.
CLI_CONTENT_LOOKUP = "/.well-known/elastos/carrier-bootstrap.json?role=publisher"


class CliBootstrap:
    """Serve admitted installer bytes; record and refuse every M2 HTTP fallback."""
    def __init__(self, root, manifest):
        self.root, self.manifest = root, manifest
        self.publication, self.enabled, self.fallback_requests, self.errors = None, False, 0, 0
        self.reading, self.content_lookups = False, 0
        owner = self
        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass
            def setup(self):
                super().setup()
                self.connection.settimeout(5)
            def do_GET(self):
                if not owner.enabled:
                    if owner.reading and self.path == CLI_CONTENT_LOOKUP:
                        owner.content_lookups += 1
                    else:
                        owner.fallback_requests += 1
                    self.send_error(503)
                    return
                routes = {"/release-head.json": "head", "/release.json": "release",
                          "/artifacts/elastos-" + manifest["platform"]: "binary",
                          "/artifacts/components-" + manifest["platform"] + ".json": "components",
                          "/artifacts/model-catalog.json": "catalogue"}
                key = routes.get(self.path)
                if key is None:
                    self.send_error(404)
                    return
                relative = owner.publication[key]
                path, binding = cli_path(root, relative), manifest["files"][relative]
                if digest(path) != binding["sha256"]:
                    self.send_error(409)
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(binding["bytes"]))
                self.end_headers()
                with path.open("rb") as stream:
                    shutil.copyfileobj(stream, self.wfile)
        class Server(http.server.ThreadingHTTPServer):
            def handle_error(self, *_):
                owner.errors += 1
        self.server = Server(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = False
        self.url = "http://127.0.0.1:" + str(self.server.server_port)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @contextlib.contextmanager
    def content(self):
        """While a journey of its own reads content and updates nothing, a look for the holder's address is counted apart."""
        self.reading = True
        try:
            yield
        finally:
            self.reading = False

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
        need(not self.thread.is_alive(), "installer bootstrap server survived cleanup")


def cli_copy_target(destination, relative):
    target = cli_path(destination, relative)
    parent = target.parent
    while True:
        if parent.exists():
            info = parent.lstat()
            need(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid(), "copy parent must be an owned directory")
        if parent == destination:
            break
        parent = parent.parent
    try:
        info = target.lstat()
    except FileNotFoundError:
        return target, None
    need(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid(), "copy target must be an owned regular file")
    return target, (info.st_dev, info.st_ino, info.st_mode, info.st_uid)


def cli_copy(root, manifest, mapping, destination):
    for relative, source_relative in mapping.items():
        source_path = cli_path(root, source_relative)
        target, original = cli_copy_target(destination, relative)
        binding = manifest["files"][source_relative]
        need(stat.S_ISREG(source_path.lstat().st_mode), "copy source must be a regular file")
        need(digest(source_path) == binding["sha256"], "fixture changed before copy")
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        need(cli_copy_target(destination, relative)[1] == original, "copy target changed before preparation")
        descriptor, temporary = tempfile.mkstemp(prefix=".elastos-fixture-copy-", dir=target.parent)
        temporary = Path(temporary)
        try:
            with os.fdopen(descriptor, "wb") as output, source_path.open("rb") as source:
                shutil.copyfileobj(source, output)
                os.fchmod(output.fileno(), binding["mode"])
            info = temporary.lstat()
            need(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid()
                 and stat.S_IMODE(info.st_mode) == binding["mode"], "copied fixture ownership/mode differs")
            need(digest(temporary) == binding["sha256"], "copied fixture bytes differ")
            need(cli_copy_target(destination, relative)[1] == original, "copy target changed before replacement")
            os.replace(temporary, target)
        finally:
            temporary.unlink(missing_ok=True)


def cli_release_binds_holder(root, manifest, name, binary_sha, components_sha):
    """True when this publication is the signed pair for the holder's own files."""
    publication = manifest["publications"][name]
    files = manifest["files"]
    release = cli_json(cli_path(root, publication["release"]))
    head = cli_json(cli_path(root, publication["head"]))
    payload = release.get("payload") if isinstance(release, dict) else None
    head_payload = head.get("payload") if isinstance(head, dict) else None
    signer = manifest["signer_did"]
    if release.get("signer_did") != signer or head.get("signer_did") != signer:
        return False
    if not isinstance(payload, dict) or not isinstance(head_payload, dict):
        return False
    if payload.get("channel") != manifest["channel"] or head_payload.get("channel") != manifest["channel"]:
        return False
    if payload.get("version") != head_payload.get("version"):
        return False
    if head_payload.get("release_sha256") != files[publication["release"]]["sha256"]:
        return False
    platforms = payload.get("platforms")
    info = platforms.get(manifest["platform"]) if isinstance(platforms, dict) else None
    if not isinstance(info, dict):
        return False
    binary = info.get("binary") if isinstance(info.get("binary"), dict) else {}
    components = info.get("components") if isinstance(info.get("components"), dict) else {}
    if binary.get("sha256") != binary_sha or components.get("sha256") != components_sha:
        return False
    return (files[publication["binary"]]["sha256"] == binary_sha
            and files[publication["components"]]["sha256"] == components_sha)


def cli_holder_ipfs_matches(holder, components_path, release_platform):
    """The served ipfs-provider bytes must be the digest named by the signed components."""
    document = json.loads(components_path.read_bytes())
    external = document.get("external")
    if not isinstance(external, dict) or "ipfs-provider" not in external:
        return
    row = external["ipfs-provider"]
    need(isinstance(row, dict), "holder ipfs-provider row is malformed")
    platforms = row.get("platforms")
    need(isinstance(platforms, dict), "holder ipfs-provider has no platform map")
    info = platforms.get(cli_component_platform(release_platform))
    need(isinstance(info, dict), "holder ipfs-provider has no signed digest for this platform")
    relative = info.get("install_path") or row.get("install_path")
    need(isinstance(relative, str) and Path(relative).parts[:1] == ("bin",)
         and ".." not in Path(relative).parts, "holder ipfs-provider install path differs")
    provider = holder / CLI_DATA / relative
    need(provider.is_file() and not provider.is_symlink(), "holder ipfs-provider file is missing")
    need(info.get("checksum") == "sha256:" + digest(provider),
         "holder ipfs-provider bytes differ from the signed components digest")


def cli_write_private(path, data):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        view = memoryview(data)
        while view:
            written = os.write(descriptor, view)
            need(written > 0, "private release write stalled")
            view = view[written:]
        os.fchmod(descriptor, 0o600)
    finally:
        os.close(descriptor)


def cli_install_holder_signed_release(holder, root, manifest):
    """Admit the signed release whose Runtime and components the holder is serving.

    v2.0.1 setup fetches those bytes from this gateway. ipfs-provider starts only
    from that signed digest (verify_installed_component_start). The hop already
    signed the pair. sources.json is live trust state, so it stays out of the
    public holder file mapping.
    """
    binary = holder / ".local/bin/elastos"
    data = holder / CLI_DATA
    components = data / "components.json"
    need(binary.is_file() and not binary.is_symlink(), "holder Runtime is not a regular file")
    need(components.is_file() and not components.is_symlink(), "holder components are not a regular file")
    publications = manifest["publications"]
    need("new" in publications and "old" in publications, "holder publications are incomplete")
    binary_sha, components_sha = digest(binary), digest(components)
    names = ("new", "old", *[name for name in publications if name not in ("new", "old")])
    chosen = next((name for name in names
                   if cli_release_binds_holder(root, manifest, name, binary_sha, components_sha)), None)
    need(chosen is not None, "holder has no signed release for the Runtime and components it serves")
    publication = publications[chosen]
    cli_holder_ipfs_matches(holder, components, manifest["platform"])
    installation = data / "installation"
    sources_path = data / "sources.json"
    need(not installation.exists() and not sources_path.exists(), "holder already has a trusted release")
    installation.mkdir(mode=0o700)
    installation.chmod(0o700)
    cli_write_private(installation / "release.json", cli_path(root, publication["release"]).read_bytes())
    cli_write_private(installation / "release-head.json", cli_path(root, publication["head"]).read_bytes())
    payload = cli_json(installation / "release.json")["payload"]
    head_cid = manifest["files"][publication["head"]]["cid"]
    need(isinstance(head_cid, str) and head_cid, "holder release head has no CID")
    write(sources_path, {"schema": "elastos.trusted-sources/v1", "default_source": "holder", "sources": [{
        "name": "holder", "publisher_dids": [manifest["signer_did"]], "channel": payload["channel"],
        "install_path": str(binary.resolve()), "installed_version": payload["version"], "head_cid": head_cid}]})
    sources_path.chmod(0o600)


def cli_coordination(home_path, required=True):
    path, original = cli_copy_target(home_path, CLI_DATA + "/host-process.lock")
    if original is None:
        need(not required, "Runtime coordination file absent")
        return {"status": "absent"}
    # The Runtime creates this lock with the person's umask (clamped to at least 022)
    # inside its 0700 data directory: owned by them, never writable by anyone else.
    need(original[3] == os.geteuid() and stat.S_IMODE(original[2]) & 0o7022 == 0,
         "Runtime coordination file mode differs")
    with path.open("rb") as stream:
        info = os.fstat(stream.fileno())
        need((info.st_dev, info.st_ino, info.st_mode, info.st_uid) == original, "Runtime coordination file changed during inspection")
        try:
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError("Runtime coordination lock is held") from error
        try:
            raw = stream.read(4097)
            need(len(raw) <= 4096, "Runtime coordination metadata exceeds its bound")
            def unique_fields(pairs):
                need(len(dict(pairs)) == len(pairs), "Runtime coordination metadata repeats a field")
                return dict(pairs)
            metadata = json.loads(raw, object_pairs_hook=unique_fields)
            birth = metadata.get("process_birth")
            need(isinstance(metadata, dict)
                 and set(metadata) in ({"pid", "role", "addr"}, {"pid", "role", "addr", "process_birth"})
                 and ("process_birth" not in metadata or (type(birth) is str and bool(birth)))
                 and type(metadata["pid"]) is int and 0 < metadata["pid"] <= 0xffffffff
                 and metadata["role"] == "principal-root-upgrade" and metadata["addr"] == "offline",
                 "Runtime coordination metadata differs")
        finally:
            fcntl.flock(stream, fcntl.LOCK_UN)
    return {"status": "released", **metadata}


def cli_installed_metadata(home_path):
    directory = cli_path(home_path, CLI_DATA + "/installation")
    try:
        info = directory.lstat()
    except FileNotFoundError:
        return None
    need(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid()
         and stat.S_IMODE(info.st_mode) == 0o700, "installed metadata directory ownership/mode differs")
    need({path.name for path in directory.iterdir()} == {"release-head.json", "release.json"},
         "installed metadata inventory differs")
    snapshot = {}
    for relative in CLI_INSTALLED_METADATA:
        path = home_path / CLI_DATA / relative
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor, "rb") as stream:
            info = os.fstat(stream.fileno())
            need(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid() and info.st_nlink == 1
                 and stat.S_IMODE(info.st_mode) == 0o600 and info.st_size <= 256 * 1024,
                 "installed metadata file ownership/mode/bound differs")
            raw = stream.read(256 * 1024 + 1)
            need(len(raw) <= 256 * 1024, "installed metadata file grew beyond its bound")
            snapshot[relative] = hashlib.sha256(raw).hexdigest()
    return snapshot


def cli_expected_installed_metadata(manifest, publication_name):
    publication = manifest["publications"][publication_name]
    return {relative: manifest["files"][publication[key]]["sha256"]
            for relative, key in zip(CLI_INSTALLED_METADATA, ("head", "release"))}


def cli_legacy_installed_metadata(home_path):
    snapshot = {}
    for relative in CLI_INSTALLED_METADATA:
        path, original = cli_copy_target(home_path, CLI_DATA + "/" + CLI_PUBLISHER + "/" + Path(relative).name)
        need(original is not None, "legacy installed metadata absent")
        info = path.lstat()
        need(info.st_nlink == 1 and info.st_mode & 0o7022 == 0 and info.st_size <= 256 * 1024,
             "legacy installed metadata ownership/mode/bound differs")
        snapshot[relative] = digest(path)
    return snapshot


def cli_preserve(manifest, directory):
    groups = manifest["preserve"]
    return {**groups, "data": groups["data"] + [p for p in (*CLI_V3_DATA, CLI_OPEN_WALLET_KEY)
                                                       if cli_path(directory, p).exists()]}


def cli_check_v3_data(before, current, *, cutover=False):
    # Only the first signed cutover adds the two locked keys, in place of the open wallet key.
    # Never re-baseline other files, or let two missing paths compare equal.
    locked, expected = (CLI_ARCHIVE_KEY, CLI_WALLET_KEY), dict(before)
    if cutover:
        for key in locked:
            expected.setdefault(key, current.get(key))
    empty = hashlib.sha256(b"").hexdigest()
    verified = [path for path in CLI_V3_DATA if current.get(path) and current[path] == expected.get(path)
                and empty not in current[path].values()]
    need(len(verified) == len(CLI_V3_DATA), "Home lost or changed v3 update data")
    need((CLI_OPEN_WALLET_KEY in before) == cutover and CLI_OPEN_WALLET_KEY not in current,
         "the open wallet key was not replaced exactly once, when the owner set the passphrase")
    if cutover:
        before.pop(CLI_OPEN_WALLET_KEY)
        before.update({key: current[key] for key in locked})
    return verified


def cli_state(manifest, home_path, coordination=True):
    """This Home's installed files and data. The Runtime lock last written by an offline CLI
    upgrade is admitted (coordination=True); after a Home gateway ran, the lock names that
    gateway instead, so a caller that just stopped Home skips that admission."""
    directory = home_path / CLI_DATA
    coordination = cli_coordination(home_path) if coordination else None
    sources = cli_json(directory / "sources.json")
    need(sources["default_source"] == "default" and len(sources["sources"]) == 1, "one installer-owned source required")
    return {"binary": digest(home_path / ".local/bin/elastos"),
            "components": digest(directory / "components.json"),
            "catalogue": digest(directory / "model-catalog.json"), "sources": sources, "coordination": coordination,
            "installed_metadata": cli_installed_metadata(home_path),
            # Release support changes with the release; cli_verify_setup_support checks it per release.
            "data": {relative: binding for relative, binding in (files(directory) or {}).items()
                     if relative not in ("sources.json", "components.json", "model-catalog.json", "host-process.lock", *CLI_INSTALLED_METADATA)
                     and not relative.startswith(("backups/principal-root-upgrade-", *CLI_RELEASE_SUPPORT))},
            "preserved": {key: {relative: files(cli_path(directory, relative)) for relative in paths}
                          for key, paths in cli_preserve(manifest, directory).items()}}



def cli_repeat_custody(root, manifest, home_path):
    """Exact custody files for installed capsule folders, derived from the new release.
    Native executables keep their existing receipts; capsule archives, bundle-CID
    receipts and the ledger are completed by the first candidate repeat.
    """
    publication = manifest["publications"]["new"]
    release = cli_json(root / publication["release"])["payload"]
    records = release.get("capsule_records_v2")
    # Small observer self-tests also exercise the pre-records fixture format.
    need(records is not None or "previous" not in manifest, "hop release has no v2 capsule records")
    if records is None:
        return {}
    components = cli_json(root / publication["components"])
    platform_name = cli_component_platform(manifest["platform"])
    directory = home_path / CLI_DATA
    expected, ledger = {}, {}
    for name, component in components["external"].items():
        for descriptor in (component, component.get("capsule_metadata")):
            if descriptor is None:
                continue
            keys = (platform_name, *CLI_PLATFORM_ALIASES.get(platform_name, ()), "*")
            info = next((descriptor["platforms"][key] for key in keys if key in descriptor.get("platforms", {})), None)
            if info is None:
                continue
            relative = info.get("install_path", descriptor.get("install_path", ""))
            if not relative.startswith("capsules/") or not (directory / relative).is_dir():
                continue
            need(relative == "capsules/" + name, "repeat custody folder differs from its release name")
            matches = [row["payload"] for row in records if row["payload"]["name"] == name
                       and row["payload"]["release_path"] == info.get("release_path")]
            need(len(matches) == 1, "repeat custody record is absent or ambiguous")
            record = matches[0]
            sha = info.get("checksum", "").removeprefix("sha256:")
            need(re.fullmatch(r"[0-9a-f]{64}", sha) and record["sha256"] == sha
                 and record["cid"] == info["cid"] and record["bundle_cid"] == info["bundle_cid"],
                 "repeat custody record differs from components")
            expected["capsules/.archives/" + sha] = sha
            receipt = (record["bundle_cid"] + "\n").encode()
            expected["capsules/." + name + ".elastos-install-cid"] = hashlib.sha256(receipt).hexdigest()
            ledger[str((directory / relative).resolve())] = record["bundle_cid"]
    if ledger:
        expected["capsules/.install-cids.lock"] = hashlib.sha256(b"").hexdigest()
        raw = json.dumps(ledger, indent=2, sort_keys=True, ensure_ascii=False).encode()
        expected["capsules/install-cids.json"] = hashlib.sha256(raw).hexdigest()
    return expected


def cli_verify_repeat_custody(before, after, custody):
    additions = {path: sha for path, sha in custody.items() if path not in before}
    need(all(before[path] == sha for path, sha in custody.items() if path in before),
         "installed custody differs before first repeat")
    need(after == before | additions,
         "first repeat changed files beyond the release custody additions or changed user data")
    return sorted(additions)


def cli_repeat_did_not_fetch(text):
    # Signed head/release discovery still runs. Support fetches announce their
    # capsule before entering the Carrier transport, including a failed fetch.
    need(not re.search(r"Resolving .* from elastos://|Trying elastos://|Downloading |Repaired installed support", text),
         "second repeat fetched or repaired installed support")


def cli_refusal_state(manifest, case, home_path):
    """The unknown-kind refusal must also leave the installed release support (providers, capsule files) untouched."""
    state = cli_state(manifest, home_path)
    if case == CLI_INSTALLER_CASE:
        state["support"] = {relative: binding for relative, binding in (files(home_path / CLI_DATA) or {}).items()
                            if relative.startswith(CLI_RELEASE_SUPPORT)}
    return state


def cli_install_gateway(home_path, present):
    """Add or remove the publisher's https gateway the install command names; the fixture serves
    loopback http. A running Home rereads sources.json at each check and apply, so it is replaced whole."""
    path = home_path / CLI_DATA / "sources.json"
    sources = cli_json(path)
    gateways = next(s for s in sources["sources"] if s["name"] == sources["default_source"])["gateways"]
    need((CLI_INSTALL_GATEWAY in gateways) != present, "install gateway is already " + ("added" if present else "removed"))
    if present:
        gateways.append(CLI_INSTALL_GATEWAY)
    else:
        gateways.remove(CLI_INSTALL_GATEWAY)
    partial = path.with_name(path.name + ".partial")
    partial.write_text(json.dumps(sources, indent=2) + "\n")
    partial.chmod(stat.S_IMODE(path.stat().st_mode))
    os.replace(partial, path)


def cli_refusal_boundary(case):
    return {"tampered-binary": "SHA-256", "wrong-platform": "platform", "wrong-version": "version",
            CLI_INSTALLER_CASE: "installer"}.get(case, "sign")


def cli_asked_the_source(text):
    """The update plan names where it found the release; earlier releases use another word for it."""
    return "Discovery: Carrier" in text or "Discovery: release source" in text


def cli_refusal(case, command, stdout, stderr, unchanged):
    boundary = cli_refusal_boundary(case)
    binary_started = any(label in stdout for label in ("Downloading binary", "Downloading ElastOS for"))
    components_started = any(label in stdout for label in ("Downloading components", "Downloading the update file list"))
    # An unavailable holder, invalid CID or an unrelated failure is not a refusal proof.
    if case == "tampered-binary":
        evidence = "SHA-256 mismatch" in stderr and binary_started and not components_started and "Binary verified" not in stdout
    elif case == "wrong-platform":
        evidence = ("No release available for platform:" in stderr or "No binary CID for platform" in stderr) and not binary_started
    elif case == "wrong-version":
        evidence = ("Downloaded binary version mismatch" in stderr or "Installed binary version mismatch" in stderr) and binary_started
    elif case == CLI_INSTALLER_CASE:
        evidence = (CLI_INSTALL_COMMAND in stderr
                    and "does not know: " + CLI_FUTURE_COMPONENT in stderr
                    and "not valid" not in stdout + stderr)
    else:
        evidence = ("Signer DID mismatch" in stderr or "Signer key mismatch" in stderr or "Envelope signer differs from the pinned maintainer DID" in stderr)
        release_reached = "Fetching release:" in stdout or "Verifying release signature" in stdout
        evidence = evidence and release_reached == (case == "wrong-signer-release") and not binary_started
    return {"status": "passed" if command["exit"] == 1 and evidence and unchanged else "failed",
            "boundary": boundary, "preserved": unchanged, **command}


def cli_holder_node_id(did):
    """Decode canonical did:key spelling to Carrier key bytes; Runtime validates keys."""
    error = "holder DID requires one canonical Ed25519 did:key encoding"
    alphabet = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    need(isinstance(did, str) and len(did) == 56 and did.startswith("did:key:z6Mk")
         and all(char in alphabet for char in did[9:]), error)
    number = 0
    for char in did[9:]:
        number = number * 58 + alphabet.index(char)
    raw = number.to_bytes((number.bit_length() + 7) // 8, "big")
    need(len(raw) == 34 and raw[:2] == b"\xed\x01", error)
    return raw[2:].hex()


def cli_holder_bootstrap(current, node_id):
    need(isinstance(current, dict) and current.get("schema") == "elastos.carrier.bootstrap/v1"
         and current.get("transport") == "carrier" and current.get("role") == "publisher"
         and current.get("node_id") == node_id, "holder transport identity differs")
    ticket = current.get("ticket")
    need(isinstance(ticket, str) and 0 < len(ticket) <= 65536
         and re.fullmatch(r"[a-zA-Z2-7]+", ticket) and len(ticket) % 8 in (0, 2, 4, 5, 7),
         "holder ticket encoding invalid")
    # Runtime owns ticket decoding and authenticated Carrier connection checks.


def cli_process_identity(pid):
    """Use the same kernel birth identity as the Runtime controller."""
    need(type(pid) is int and 0 < pid <= 0x7fffffff, "invalid fixture process identity")
    if sys.platform == "darwin":
        class BsdInfo(ctypes.Structure):
            # Darwin sys/proc_info.h, PROC_PIDTBSDINFO (flavor 3).
            _fields_ = [(name, ctypes.c_uint32) for name in (
                "flags", "status", "xstatus", "pid", "parent", "uid", "gid", "ruid", "rgid", "svuid", "svgid", "reserved")]
            _fields_ += [("comm", ctypes.c_char * 16), ("name", ctypes.c_char * 32)]
            _fields_ += [(name, ctypes.c_uint32) for name in ("nfiles", "group", "jobc", "tdev", "tpgid")]
            _fields_ += [("nice", ctypes.c_int32), ("seconds", ctypes.c_uint64), ("microseconds", ctypes.c_uint64)]
        library = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        library.proc_pidinfo.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_uint64, ctypes.c_void_p, ctypes.c_int]
        library.proc_pidinfo.restype = ctypes.c_int
        info = BsdInfo()
        ctypes.set_errno(0)
        count = library.proc_pidinfo(pid, 3, 0, ctypes.byref(info), ctypes.sizeof(info))
        if count == 0 and ctypes.get_errno() == errno.ESRCH:  # Other kernel failures retain refusal.
            return None
        need(count == ctypes.sizeof(info) and info.pid == pid and info.status != 5,
             "fixture kernel process identity is incomplete")
        return {"pid": pid, "parent": info.parent, "group": info.group,
                "start": f"macos:{info.seconds}:{info.microseconds}"}
    need(sys.platform.startswith("linux"), "fixture process identity requires Darwin or Linux")
    path = Path(f"/proc/{pid}/stat")
    try:
        value = path.read_text()
    except FileNotFoundError:
        return None
    fields = value[value.rindex(")") + 2:].split()
    need(len(fields) >= 20 and fields[0] != "Z", "fixture kernel process identity is incomplete")
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    return {"pid": pid, "parent": int(fields[1]), "group": int(fields[2]), "start": "linux:" + boot + ":" + fields[19]}


def cli_process_executable(pid):
    if sys.platform == "darwin":
        library = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        library.proc_pidpath.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
        library.proc_pidpath.restype = ctypes.c_int
        buffer = ctypes.create_string_buffer(4096)
        count = library.proc_pidpath(pid, buffer, len(buffer))
        need(0 < count < len(buffer), "fixture executable kernel path is incomplete")
        return os.fsdecode(buffer.value)
    need(sys.platform.startswith("linux"), "fixture executable identity requires Darwin or Linux")
    return os.readlink(f"/proc/{pid}/exe")


def cli_home_temp_dir():
    # cli_environment sets or clears TMPDIR. Give Runtime and proc_pidpath the same physical root.
    return Path(CLI_OWN_TEMP or tempfile.gettempdir()).resolve(strict=True)


def cli_executable_matches(pid, installed, binding, handed_over=False):
    """Signed macOS starts use VerifiedExecutable copies. Legacy starts run in place. When a newer Home hands an
    interrupted update over to the published release's updater, that one runs from such a copy too. If its program
    is older than the copy's lock, it cannot hold it; everything else about the copy must still be right."""
    try:
        observed = cli_process_executable(pid)
        if observed == str(installed):
            return True
        if sys.platform != "darwin":
            return False
        root = cli_home_temp_dir()
        if not re.fullmatch(re.escape(str(root)) + r"/elastos-exec-[A-Za-z0-9]{6}/executable", observed):
            return False
        directory = Path(observed).parent
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
        parent = os.open(directory, flags | os.O_DIRECTORY)
        try:
            info = os.fstat(parent)
            if info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o700:
                return False

            def opened(name):
                return os.fdopen(os.open(name, flags, dir_fd=parent), "rb")

            def unchanged(before, path):
                after = path.lstat()
                return (os.path.samestat(before, after) and before.st_size == after.st_size
                        and before.st_ctime_ns == after.st_ctime_ns)

            with opened("executable") as image, opened(".exec-copy.lock") as lock:
                executable, marker = os.fstat(image.fileno()), os.fstat(lock.fileno())
                for entry, mode in ((executable, 0o500), (marker, 0o600)):
                    if not (stat.S_ISREG(entry.st_mode) and entry.st_uid == os.geteuid()
                            and entry.st_nlink == 1 and stat.S_IMODE(entry.st_mode) == mode):
                        return False
                # Read at most the inventoried release size, even if the file grows.
                if executable.st_size != binding["bytes"]:
                    return False
                program = image.read(executable.st_size)
                if hashlib.sha256(program).hexdigest() != binding["sha256"]:
                    return False
                # Runtime holds a shared lock. Probe once without waiting or retaining a lock.
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    fcntl.flock(lock, fcntl.LOCK_UN)
                    if not handed_over or b".exec-copy.lock" in program:
                        return False
                except BlockingIOError:
                    pass
                return (unchanged(info, directory) and unchanged(executable, Path(observed))
                        and unchanged(marker, directory / ".exec-copy.lock"))
        finally:
            os.close(parent)
    except (OSError, ValueError, RuntimeError):
        return False


def cli_names_file(path, info):
    try:
        return os.path.samestat(os.lstat(path), info)
    except FileNotFoundError:
        return False


def cli_private_json(path, limit=256 * 1024, private=True):
    """A Home record the observer reads. Private records are exactly 0600; the host lock
    (private=False) follows the person's umask and must only be closed to others' writes."""
    for attempt in range(3):
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor, "rb") as stream:
            info = os.fstat(stream.fileno())
            # A checkpoint rename can retire the inode between open and fstat.
            # Validate each replacement, with at most three opens in total.
            if attempt < 2 and info.st_nlink == 0 and (
                    Path(path).parts[-2:] == ("update-controller", "status.json")
                    or Path(path).name == ".elastos.update-journal.json"):
                # For a moment after the rename, Linux still opens the retired file by this
                # name. Three opens can fall into that moment, so wait for its end first.
                deadline = time.monotonic() + 1
                while cli_names_file(path, info) and time.monotonic() < deadline:
                    time.sleep(.001)
                continue
            mode = stat.S_IMODE(info.st_mode)
            need(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid() and info.st_nlink == 1
                 and (mode == 0o600 if private else mode & 0o7022 == 0) and info.st_size <= limit,
                 "private Home record ownership or bound differs")
            raw = stream.read(limit + 1)
            break
    need(len(raw) <= limit, "private Home record grew beyond its bound")

    def unique(pairs):
        need(len(dict(pairs)) == len(pairs), "private Home record repeats a field")
        return dict(pairs)
    return json.loads(raw, object_pairs_hook=unique)


def cli_restart_record(journal):
    try:
        return cli_private_json(journal, 65536).get("restart") or {}
    except FileNotFoundError:
        # The transaction can retire its journal between any two observations.
        return {}


def cli_crash_candidate(processes, manifest, binary, process, browser, release=CLI_SYSTEM_PHASE, kill=True, previous="new"):
    # A missing or superseded journal cannot authorize a signal. Both reads
    # share one 420 s polling deadline, including any atomic replacement.
    journal = binary.parent / ".elastos.update-journal.json"
    deadline = time.monotonic() + 420
    while time.monotonic() < deadline and process.poll() is None and browser.poll() is None:
        record = cli_restart_record(journal)
        if record.get("phase") == "candidate_running":
            plan = record["plan"]
            child = cli_process_identity(record["pid"])
            binding = manifest["files"][manifest["publications"][release]["binary"]]
            need(child and child["parent"] == process.pid and child["group"] == child["pid"]
                 and child["start"] == record["process_start"]
                 and plan["candidate_version"] == manifest[release]["version"]
                 and plan["previous_version"] == manifest[previous]["version"]
                 and digest(binary) == binding["sha256"] and cli_executable_matches(child["pid"], binary, binding),
                 "candidate differs from the signed update")
            latest = cli_restart_record(journal)
            if time.monotonic() >= deadline:
                break
            if latest == record:
                started = time.monotonic_ns()
                if not kill:
                    return plan, started, journal
                need(processes.signal_process(child["pid"], signal.SIGKILL, start=child["start"], group=True),
                     "candidate ended or changed before the crash test")
                return plan, started, journal
        time.sleep(.02)
    raise ValueError("signed update did not start a candidate")


def cli_home_base(value, public=False):
    url = urllib.parse.urlsplit(value)
    need(url.scheme == "http" and url.hostname in ("localhost", "127.0.0.1", "::1") and url.port
         and not url.username and not url.password and not url.query and not url.fragment,
         "Home readiness address is not exact loopback HTTP")
    need(url.path == ("/home/" if public else ""), "Home readiness address has an unexpected path")
    need(not public or value in ("http://localhost:8090/home/", "http://127.0.0.1:8090/home/", "http://[::1]:8090/home/"),
         "Home readiness listener differs")
    return url


def cli_home_response(url, limit, payload=None, token=None):
    class RefuseRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args):
            raise ValueError("Home readiness response redirected")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), RefuseRedirect())
    headers = {"Content-Type": "application/json"} if payload is not None else {}
    if token is not None:
        headers["Authorization"] = "Bearer " + token
    request = urllib.request.Request(url, data=None if payload is None else json.dumps(payload).encode(), headers=headers)
    try:
        with opener.open(request, timeout=2) as response:
            need(response.status == 200, "Home readiness response refused")
            raw = response.read(limit + 1)
    except OSError as error:
        # Python's own words are "timed out", without a name for who or what. Its
        # socket has an error of its own for this before 3.10, also on a Mac.
        if isinstance(getattr(error, "reason", error), (TimeoutError, socket.timeout)):
            raise ValueError("Home did not answer " + urllib.parse.urlsplit(url).path + " within 2 s") from error
        raise
    need(len(raw) <= limit, "Home readiness response exceeds its bound")
    return raw


def cli_changed(before, after, name=""):
    """The names of what is not the same in both. No content is told."""
    if isinstance(before, dict) and isinstance(after, dict):
        for key in sorted({*before, *after}):
            yield from cli_changed(before.get(key), after.get(key), f"{name}/{key}" if name else str(key))
    elif before != after:
        yield name + (" is new" if before is None else " is gone" if after is None else " differs")


def cli_runtime(home_path):
    """The installed Runtime of a Home. From 2.1.0-rc.5 on the installer puts it into the data folder, and the command in
    ~/.local/bin is a link to it."""
    command, kept = home_path / ".local/bin/elastos", home_path / CLI_DATA / "bin/elastos"
    return kept if command.is_symlink() and os.readlink(command) == str(kept) else command


def cli_home_snapshot(manifest, home_path):
    directory = home_path / CLI_DATA
    return {"binary": digest(cli_runtime(home_path)), "components": digest(directory / "components.json"),
            "catalogue": digest(directory / "model-catalog.json"), "sources": cli_json(directory / "sources.json"),
            "identity": digest(directory / "identity/device.key"),
            "installed_metadata": cli_installed_metadata(home_path),
            "publisher": files(directory / CLI_PUBLISHER),
            "preserved": {key: {relative: files(cli_path(directory, relative)) for relative in paths}
                          for key, paths in cli_preserve(manifest, directory).items()}}


def cli_rollback_release_snapshot(home_path, roots=None):
    """Bind the installed and kept release files, including update recovery files."""
    data = home_path / CLI_DATA
    # Match the transaction destinations and support roots in install_transaction.rs
    # and install_transaction/support.rs. Home writes logs and state outside these roots.
    roots = roots or (home_path / ".local/bin",
             *(data / name for name in (
                 "components.json", "sources.json", "model-catalog.json", "installation", CLI_PUBLISHER, "releases",
                 "bin", "capsules", "libexec", "tools", "scripts",
                 ".elastos.update-journal.json", ".elastos.update-journal.tmp", ".elastos.update-spare",
                 ".elastos.update-stage", ".elastos.update-rollback", ".elastos.update-support",
                 "identity/device.key", "update-controller/runtime", "update-controller/receipt.json")))
    snapshot = {}

    def visit(path, info):
        content = digest(path) if stat.S_ISREG(info.st_mode) else (
            os.readlink(path) if stat.S_ISLNK(info.st_mode) else None)
        snapshot[str(path.relative_to(home_path))] = (info.st_mode, info.st_uid, info.st_gid, content)
        if stat.S_ISDIR(info.st_mode):
            for child in path.iterdir():
                visit(child, child.lstat())

    for path in roots:
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        visit(path, info)
    return snapshot


def cli_home_identity_detail(pid, status, controller, host, sample_ns, executable_matches, release):
    """Keep the rejected samples. The later census is context only, before cleanup signals the controller."""
    start = status.get("controller_start")
    # Only kernel birth fields belong in the public failure, never arbitrary status text or command lines.
    if not isinstance(start, str) or not re.fullmatch(r"macos:[0-9]{1,20}:[0-9]{1,6}|linux:[0-9a-f-]{36}:[0-9]{1,20}", start):
        start = "invalid"
    expected = {"controller_pid": status["controller_pid"] if type(status.get("controller_pid")) is int else "invalid",
                "controller_start": start, "controller_group": pid, "host_pid": status["host_pid"],
                "host_parent": pid, "host_group": status["host_pid"]}
    detail = {"release": release, "phase": status.get("phase") if status.get("phase") in ("ready", "restored") else "other",
              "expected": expected, "controller": controller, "host": host, "executable_matches": executable_matches,
              "sample_ns": {**sample_ns, "tree": time.time_ns()}}
    try:
        rows = cli_census()
        roots = {pid, status["host_pid"]}
        related = roots | cli_descendant_pids(rows, roots)
        tree = [row for row in rows if row["pid"] in related]
        detail["tree"] = [{key: row[key] for key in ("pid", "parent", "group")} for row in tree[:32]]
        detail["omitted"] = len(tree) - len(detail["tree"])
    except (OSError, ValueError, subprocess.SubprocessError):
        detail["tree"] = "unavailable"
    return json.dumps(detail, separators=(",", ":"))


def cli_observe_initial_home(processes, manifest, home_path, process, status, release="old", recovery_id=None, *, no_open=False, failed="new"):
    directory = home_path / CLI_DATA
    binding = manifest["files"][manifest["publications"][release]["binary"]]
    expected = binding["sha256"]
    controller = directory / "update-controller/runtime"
    receipt_path = directory / "update-controller/receipt.json"
    receipt = cli_private_json(receipt_path)
    need(receipt["schema"] == "elastos.update-controller/v1" and receipt["data_dir"] == str(directory)
         and receipt["binary"] == str(cli_runtime(home_path)) and receipt["controller"] == str(controller)
         and receipt["controller_sha256"] == expected and digest(controller) == expected,
         "installed controller receipt or Runtime hash differs")
    info = controller.lstat()
    need(stat.S_ISREG(info.st_mode) and info.st_uid == os.geteuid() and info.st_nlink == 1
         and stat.S_IMODE(info.st_mode) == 0o700, "installed controller ownership differs")
    signed = base64.b64decode(receipt["signed_controller_release"], validate=True)
    need(hashlib.sha256(signed).hexdigest() == manifest["files"][manifest["publications"][release]["release"]]["sha256"]
         and receipt["trusted_source"] == source_for_home(home_path), "controller signed release or trust differs")
    launch = receipt["launch"]
    expected_args = [b"home", b"--browser"] + ([b"--no-open"] if no_open else [])
    need([base64.b64decode(value, validate=True) for value in launch["args"]] == expected_args
         and base64.b64decode(launch["cwd"], validate=True) == os.fsencode(home_path)
         and hashlib.sha256(json.dumps({key: launch[key] for key in ("args", "environment", "cwd")}, separators=(",", ":")).encode()).hexdigest() == receipt["launch_sha256"],
         "controller launch receipt differs")
    sample_ns = {"controller": time.time_ns()}
    controller_identity = cli_process_identity(process.pid)
    sample_ns["host"] = time.time_ns()
    host_identity = cli_process_identity(status["host_pid"])
    controller_matches = host_matches = None  # An earlier mismatch leaves the executable check untested.
    if (controller_identity is not None and controller_identity["group"] == process.pid
            and status["controller_pid"] == process.pid and status["controller_start"] == controller_identity["start"]
            and host_identity is not None and host_identity["parent"] == process.pid
            and host_identity["group"] == host_identity["pid"]):
        controller_matches = cli_executable_matches(process.pid, controller, binding,
                                                    handed_over=release == "old" and recovery_id is not None)
        host_matches = cli_executable_matches(host_identity["pid"], cli_runtime(home_path), binding)
    if not (controller_matches and host_matches):
        detail = cli_home_identity_detail(process.pid, status, controller_identity, host_identity, sample_ns,
                                          {"controller": controller_matches, "host": host_matches}, release)
        raise ValueError("controller or owned Home child identity differs: " + detail)
    generation = status["generation"]
    need(re.fullmatch(r"[0-9a-f]{32}", generation) and status["phase"] == ("restored" if recovery_id else "ready")
         and status["current_version"] == manifest[release]["version"] and status["id"] == recovery_id
         and status["new_version"] == (manifest[failed]["version"] if recovery_id else None),
         "controller initial readiness status differs")
    coords_path = directory / "gateway-runtime-coords.json"
    coords = cli_private_json(coords_path)
    need(coords["runtime_kind"] == "gateway" and coords["pid"] == host_identity["pid"]
         and coords["generation"] == generation and coords["binary_sha256"] == expected
         and re.fullmatch(r"[0-9a-f]{64}", coords["attach_secret"]), "live gateway coordinates differ")
    cli_home_base(coords["home_url"], public=True)
    cli_home_base(coords["api_url"])
    host_lock = cli_private_json(directory / "host-process.lock", 4096, private=False)
    need(host_lock["pid"] == host_identity["pid"] and host_lock["role"] == "gateway"
         and host_lock["addr"] == "localhost:8090" and host_lock["generation"] == generation
         and lock_state(directory / "host-process.lock") == "held"
         and lock_state(directory / "update-controller/controller.lock") == "held", "live Home ownership lock differs")
    attached = json.loads(cli_home_response(coords["api_url"] + "/api/auth/attach", 16 * 1024,
                                           {"secret": coords["attach_secret"], "scope": "client"}))
    token = attached.get("token")
    need(isinstance(token, str) and token and attached.get("session_type") == "capsule", "private Home attach refused")
    health_reply = json.loads(cli_home_response(coords["api_url"] + "/api/health", 4096, token=token))
    need(health_reply["version"] == manifest[release]["version"], "authenticated Home health version differs")
    document = directory / manifest["initial_home"]["entrypoint"]
    served = cli_home_response(coords["home_url"], 2 * 1024 * 1024)
    need(hashlib.sha256(served).hexdigest() == digest(document), "served Home differs from its installed capsule")
    need(cli_process_identity(process.pid) == controller_identity and cli_process_identity(host_identity["pid"]) == host_identity
         and cli_private_json(coords_path) == coords and process.poll() is None, "Home generation changed during readiness proof")
    processes.roots[str(controller)] = {expected}
    # A gateway can outlive its controller with only an fd or private copy in argv.
    processes.providers[host_identity["pid"]] = host_identity["start"]
    processes.observe_providers(host_identity["pid"])
    return {"status": "passed", "proof_scope": "installed-initial-home", "support_scope": "frozen-source-home",
            "controller": controller_identity, "host": host_identity, "generation": generation,
            "controller_receipt_sha256": digest(receipt_path), "controller_sha256": expected,
            "gateway_coords_sha256": digest(coords_path), "home_sha256": hashlib.sha256(served).hexdigest(),
            "home_url": coords["home_url"], "api_url": coords["api_url"], "authenticated_health": True}


def source_for_home(home_path):
    sources = cli_json(home_path / CLI_DATA / "sources.json")
    return next(value for value in sources["sources"] if value["name"] == sources["default_source"])


def cli_port_released(value):
    url = urllib.parse.urlsplit(value)
    for family, kind, protocol, _, address in socket.getaddrinfo(url.hostname, url.port, type=socket.SOCK_STREAM):
        with socket.socket(family, kind, protocol) as probe:
            probe.settimeout(.2)
            need(probe.connect_ex(address) != 0, "initial Home listener survives shutdown")


def cli_check_sentinels(manifest, directory):
    for name in ("config/fixture.json", "state/sentinel", "capsules/sentinel/data"):
        path = cli_path(directory, name)
        source = manifest["consumer"]["files"].get(name)
        need(path.is_file() and digest(path) == manifest["files"].get(source, {}).get("sha256"),
             "Home lost or changed " + name)


def cli_check_user_data(proof, stages):
    need(isinstance(proof, dict) and proof.get("localhost_file_sha256_matches") is True,
         "Home lacks matching user document checksums")
    required = {"before", "rollback", "cutover", "next", "undo"}
    need(set(proof) == required | {"localhost_file_sha256_matches"}, "Home user data checks are incomplete")
    for name in required:
        cli_check_data_row(name, proof[name])
    need(len({proof[name]["wallet_account_sha256"] for name in required}) == 1, "Home wallet account changed")
    need(len({proof[name]["messages_sha256"] for name in required}) == 1, "the person's messages changed")
    need(len({proof[name]["contact_sha256"] for name in required}) == 1, "the person's contact changed")
    for key, what in CLI_MADE.items():
        need(len({proof[name][key] for name in required}) == 1, what + " changed")
    revision = proof["before"]["revision"]
    written = stages.get("post-update-item")
    need(all(proof[key]["revision"] == revision for key in required - {"undo"})
         and proof["undo"]["revision"] > revision and isinstance(written, dict)
         and written.get("theme") == "light" and type(written.get("revision")) is int
         and written["revision"] == proof["undo"]["revision"], "Home preference revision changed")


def cli_passphrase_undo_refusal(installed, version):
    """What Undo says in a Home with a passphrase when that release has no signed app records."""
    return (f"This Home cannot go back from {installed} to {version} with Undo. That version cannot open keys protected by a "
            "Home passphrase, so your private files and wallet would not open. Nothing was changed. "
            "(update required: this Home's release predates signed capsule records)")


# What the person answered the apps on the published release (update-hop-kept.mjs).
CLI_APP_ANSWERS = ("app_yes_works", "app_no_refuses", "apps_ask_nothing_again")
# What the person made there (update-hop-made.mjs), by the names that the description of a good run uses.
CLI_MADE = {"talk_sha256": "the talk with Assistant", "published_sha256": "the published document",
            "large_file_sha256": "the file over 16 MiB", "photo_sha256": "the photo", "linked_wallet_sha256": "the linked wallet"}
# What the person sees of the update at a desk and with a phone (update-hop-seen.mjs): the offer, that it is done, the
# photo in Library, and the screens of Assistant, People and Wallet.
CLI_SEEN = ("offer", "done", "photo", "screens")
# What the card of this source's System says of every offer, also after one of the same version that did not work.
CLI_OFFERED = "An update is available. Home will restart after your approval."
CLI_DATA_ROW = 2048  # the most bytes that the page test writes about one step
# Where Home has Browser (browser_available in setup/browser_config.rs). There Browser's yes is one of these answers;
# elsewhere the journey demands that Home refuses to open Browser.
CLI_BROWSER_MACHINES = ("darwin-arm64", "linux-arm64")


def cli_check_data_row(name, row):
    flags = {"same_passkey", "same_principal", "recovery_binding_matches", "root_encrypted", "guests_allowed", "sentinels_match", *CLI_APP_ANSWERS, "linked_wallet_signs_in"}
    need(isinstance(row, dict) and set(row) == flags | {"localhost_file_sha256", "wallet_account_sha256", "messages_sha256", "contact_sha256", "theme", "revision", "browser_offered", *CLI_MADE}
         and all(row[key] is True for key in flags) and row["localhost_file_sha256"] == CLI_DOCUMENT_SHA256
         and CLI_SHA256.test(row["wallet_account_sha256"]) and CLI_SHA256.test(row["messages_sha256"]) and CLI_SHA256.test(row["contact_sha256"])
         and all(CLI_SHA256.test(row[key]) for key in CLI_MADE)
         and row["theme"] == ("light" if name == "undo" else "auto")
         and type(row["revision"]) is int and row["revision"] > 0 and type(row["browser_offered"]) is bool,
         "Home user data changed at " + name)


def cli_interrupt_update(process, directory, manifest, stop, existing=()):
    # v2.0.2 setup.rs stages downloaded support in tempdir_in(data_dir) before the install journal.
    deadline = time.monotonic() + 210
    support = cli_setup_files(manifest)
    while process.poll() is None and time.monotonic() < deadline:
        status = cli_private_json(directory / "update-controller/status.json")
        phase = status["phase"]
        if phase != "ready":
            need(status["controller_pid"] == process.pid and phase in ("staging", "downloading", "verifying")
                 and status["current_version"] == manifest["old"]["version"] and status["id"]
                 and status["new_version"] == manifest["new"]["version"], "missed the approved pre-cutover update")
        if phase in ("downloading", "verifying"):
            for stage in set(directory.glob(".tmp*")).difference(existing):
                if stage.is_symlink() or not stage.is_dir():
                    continue
                for target, source in support.items():
                    path = stage / target
                    if path.is_file() and not path.is_symlink() and digest(path) == manifest["files"][source]["sha256"]:
                        need(stop() == 0, "Home did not stop during staging")
                        stopped = cli_private_json(directory / "update-controller/status.json")
                        need(stopped["controller_pid"] == process.pid and stopped["id"] == status["id"]
                             and stopped["phase"] in ("downloading", "verifying"), "interruption missed support staging")
                        return status["id"], stage, stopped["phase"], target
        time.sleep(.05)
    raise ValueError("System did not stage candidate support")


def cli_new_release_repairs(old):
    """Whether the new release puts right what a stopped updater of this release leaves (first_update.rs, `before.major < 3`)."""
    return int(old.split(".")[0]) < 3


def cli_kept_for_a_cut(home_path):
    """What the new release keeps beside a first update until the old updater has ended (first_update.rs). A folder that is
    being removed has the second name."""
    data = home_path / CLI_DATA
    return (home_path / ".local/bin/.elastos.first-update", data / "first-update.json", data / "first-update-parts",
            data / ".elastos.removing.first-update-parts")


def cli_tidied(home_path):
    """The command of the old updater has ended. The new release removes what it kept, and nothing of it may stay."""
    deadline = time.monotonic() + 90
    while left := [path.name for path in cli_kept_for_a_cut(home_path) if path.exists()]:
        need(time.monotonic() < deadline, "the new release did not remove what it kept for the first update: " + ", ".join(left))
        time.sleep(.1)


def cli_stable_start(version):
    return cli_version_order(version) == cli_version_order("2.0.2")


# The published v2.0.2 `elastos update` journals its release files and catalogue, then
# replaces installed support in place without a journal entry. "cli" stops it as soon as
# the journal exists. System updates, and this source's own command, stage support first.
# v2.0.2 needs a command to go on after either stop. So the new release, which the updater of any
# release before 3.0 started once to read the version, stays beside it and puts right what it leaves:
# "itself". Meanwhile it holds the installation, and a Home of before does not start.
# From 3.0 on the next start of Home does it: "home-start".
CLI_BEFORE_RESTART = ("staging", "prepared")
CLI_CRASH_CASES = {
    "staging": (("downloading", "verifying"), "controller-group", ("restored", "itself", "retained-controller")),
    "automatic": (("candidate_running",), "candidate", ("restored",)),
    "cold": (("candidate_running",), "controller-group", ("retained-controller",)),
    "cli": (("staging", "prepared", "committing"), "cli-group", ("itself", "home-start")),
}


def cli_crash_routes(name, old):
    # The stop of the stable journey lands after v2.0.2 wrote its journal, and before the restart plan
    # that v2.0.2 itself could go on with.
    if name == "staging" and cli_stable_start(old):
        return ("itself",)
    return CLI_CRASH_CASES[name][2]


def cli_check_crash_rollback(crash, old, new):
    need(isinstance(crash, dict) and crash.get("snapshot_sha256_matches") is True
         and crash.get("user_data_preserved") is True, "missing crash rollback proof")
    for name, (phases, killed, _) in CLI_CRASH_CASES.items():
        row = crash.get(name)
        need(isinstance(row, dict) and row.get("phase") in phases and row.get("sigkill") == killed
             and row.get("recovery") in cli_crash_routes(name, old) and row.get("version") == old
             and row.get("snapshot_sha256_matches") is True and row.get("user_data_preserved") is True
             and isinstance(row.get("snapshot_sha256"), str) and re.fullmatch("[0-9a-f]{64}", row["snapshot_sha256"])
             and row.get("restored_sha256") == row["snapshot_sha256"], "invalid crash rollback: " + name)
        if name == "staging" and cli_stable_start(old):
            need(row.get("journal_phase") in CLI_BEFORE_RESTART, "missing pre-restart staging journal")
    need(crash["staging"]["snapshot_sha256"] == crash["automatic"]["snapshot_sha256"]
         == crash["cold"]["snapshot_sha256"], "System rollback baseline changed")
    cutover = crash.get("cutover")
    need(crash["cli"].get("clean_teardown") is True and isinstance(cutover, dict)
         and cutover.get("version") == new and cutover.get("user_data_preserved") is True
         and cutover.get("clean_teardown") is True, "missing clean cutover after recovery")


def cli_confirm_rollback(home, roots, original, keeper=None, kept=None):
    restored = cli_rollback_release_snapshot(home, roots)
    if keeper in restored:
        need(restored.pop(keeper)[-1] == kept, "another program waits beside the installed one")
    need(restored == original, "crash recovery changed release or support checksums")
    def checksum(snapshot):
        return hashlib.sha256(json.dumps(snapshot, sort_keys=True).encode()).hexdigest()
    return {"snapshot_sha256": checksum(original), "restored_sha256": checksum(restored),
            "snapshot_sha256_matches": True}


def cli_crash_rollback_journey(processes, manifest, home, root, session):
    """One isolated CLI Home and one System Home. Only a durable checkpoint authorizes a kill."""
    data, binary = home / CLI_DATA, cli_runtime(home)
    journal = binary.parent / ".elastos.update-journal.json"
    controller = data / "update-controller"
    old, new = manifest["old"]["version"], manifest["new"]["version"]
    release = dict(runtime_binary=binary, components=data / "components.json", sources=data / "sources.json",
                   release_head=data / CLI_INSTALLED_METADATA[0], release_manifest=data / CLI_INSTALLED_METADATA[1])
    roots = (*release.values(), *(data / key for key in ("model-catalog.json", "bin", "capsules", "libexec", "tools", "scripts")))
    original = cli_rollback_release_snapshot(home, roots)
    hashes = {key: original[str(path.relative_to(home))][-1] for key, path in release.items()}
    # The program of the new release that waits beside the installed one stays as long as the updater runs. Where the
    # installed one lies among the helpers, that program lies there too, and it is no part of either release.
    keeper = str((binary.parent / ".elastos.first-update").relative_to(home)) if binary.parent == data / "bin" else None
    need(hashes["runtime_binary"] == manifest["old"]["binary_sha256"], "wrong crash baseline")
    before = cli_home_snapshot(manifest, home)
    proof = {}
    stable = cli_stable_start(old)

    def checkpoint(proc, name):
        deadline = time.monotonic() + 420
        while proc.poll() is None and time.monotonic() < deadline:
            # The stable journey interrupts the download separately. Its second
            # stop must land after the journal appears and before the restart plan.
            if (name == "staging" and not stable) or journal.exists():
                if name == "staging":
                    status = cli_private_json(controller / "status.json")
                    if status["phase"] not in CLI_CRASH_CASES[name][0]:
                        need(not journal.exists(), "missed staging journal")
                        time.sleep(.02)
                        continue
                    need(status["controller_pid"] == proc.pid and status["controller_start"] == processes.providers[proc.pid]
                         and status["current_version"] == old and status["new_version"] == new and status["id"]
                         and status["host_pid"] == session.identities[-1]["pid"], "wrong staging controller")
                    need(cli_private_json(controller / "active-request.json")["id"] == status["id"], "wrong staging request")
                    if not stable:
                        return status
                record = cli_private_json(journal)
                restart = record.get("restart", {})
                if name in ("staging", "cli") or restart.get("phase") == "candidate_running":
                    entries = {entry["id"]: entry for entry in record["entries"]}
                    need(record["data_dir"] == str(data) and record["binary_basename"] == binary.name
                         and len(record["entries"]) == 5 and {k: v["original_sha256"] for k, v in entries.items()} == hashes
                         and entries["runtime_binary"]["staged_sha256"] == manifest["new"]["binary_sha256"],
                         "journal does not bind the installed snapshot and candidate")
                    if name == "staging":
                        need(record.get("restart") is None and record["phase"] in CLI_BEFORE_RESTART,
                             "missed pre-restart staging journal")
                        return dict(status, journal=record)
                    if name == "cli":
                        need(not restart and record["phase"] in CLI_CRASH_CASES[name][0], "missed CLI staging")
                        return record
                    plan = restart["plan"]
                    need(record["phase"] == "committed" and record.get("support") and plan["previous_version"] == old
                         and plan["candidate_version"] == new and plan["controller_sha256"] == hashes["runtime_binary"]
                         and plan["request_id"] == cli_private_json(controller / "active-request.json")["id"],
                         "wrong candidate restart plan")
                    return record
                need(restart.get("phase") in (None, "candidate_pending", "candidate_start_claimed"), "missed candidate start")
            try:
                proc.wait(timeout=.02)
            except subprocess.TimeoutExpired:
                continue
        raise ValueError("missed crash checkpoint: " + name)

    def kill_group(proc):
        need(processes.signal_process(proc.pid, signal.SIGKILL, group=True), "crash process ownership changed")
        need(proc.wait(timeout=10) == -signal.SIGKILL, "fixture group missed SIGKILL")

    def verify_backups(record):
        # The dead controller leaves immutable rollback copies until the next Home starts.
        for key, path in release.items():
            need(digest(path.parent / ".elastos.update-rollback" / key) == hashes[key], "rollback hash differs")
        for index, entry in enumerate(record["support"]):
            staged = data / ".elastos.update-support" / ("rollback-" + str(index))
            saved = cli_rollback_release_snapshot(home, (staged,))
            relative = str((data / entry["path"]).relative_to(home))
            expected = {k: v for k, v in original.items() if k == relative or k.startswith(relative + "/")}
            actual = {str(Path(relative) / (home / k).relative_to(staged)): v for k, v in saved.items()}
            need(bool(expected) == (entry["original"] is not None) and actual == expected,
                 "staged support differs from the original Home")

    by_new_release = cli_new_release_repairs(old)

    def itself():
        """No command and no publisher: the new release repairs what the updater of v2.0.2 left, and goes."""
        session.publish(None)
        waiting = (journal, binary.parent / ".elastos.first-update", data / "first-update.json", data / "first-update-parts")
        deadline = time.monotonic() + 90
        while any(path.exists() for path in waiting):
            need(time.monotonic() < deadline, "the new release did not repair the interrupted update")
            time.sleep(.1)
        cli_confirm_rollback(home, roots, original, keeper, manifest["new"]["binary_sha256"])
        session.publish("new")
        return "itself"

    def stopped_journal():
        # The new release can be at work by now, or have finished.
        try:
            return cli_private_json(journal)
        except FileNotFoundError:
            need(by_new_release, "CLI retired the journal before the kill")
            return None

    def same_transaction(record, stopped):
        # Support preparation can add the support list and cycle through staging again.
        fixed = ("schema", "transaction_id", "data_dir", "binary_basename", "entries")
        return (stopped.get("restart") is None
                and all(key in record and stopped.get(key) == record[key] for key in fixed)
                and (not record.get("support") or stopped.get("support") == record["support"]))

    def staging_recovery(request):
        if not journal.exists():
            return itself() if by_new_release and (binary.parent / ".elastos.first-update").exists() else "restored"
        # v2.0.2 writes CandidatePending before status changes to restarting.
        pending = stopped_journal()
        if pending is None:
            return itself()
        restart = pending.get("restart")
        if restart is None:
            need(pending.get("phase") in ("staging", "prepared", *(("recovering",) if by_new_release else ())), "missed staging journal")
            # Newer Homes can hand the active System request to the retained controller before restart.
            return itself() if by_new_release else "retained-controller"
        need(pending.get("phase") == "prepared" and isinstance(restart, dict)
             and restart.get("phase") == "candidate_pending" and restart.get("plan", {}).get("request_id") == request,
             "wrong staging restart plan")
        return "retained-controller"

    for name in (("cli",) if session.cli_only else ("staging", "automatic", "cold")):
        need(not journal.exists(), "stale crash journal")
        proc = session.current()
        if name == "cli":
            need(session.stop() == 0, "CLI fixture Home failed to stop")
            session.released()
            proc = processes.spawn([str(binary), "update", "--yes"], cli_environment(home), home, "cli-interrupt")
        else:
            write(session.stages / (name + "-ready.json"), {"version": old})
        record = checkpoint(proc, name)
        phase, recovery = record["phase"], "restored"
        if name == "cli":
            kill_group(proc)
            stopped = stopped_journal()
            if stopped is not None:
                repairing = by_new_release and stopped.get("phase") == "recovering"
                need((repairing or stopped.get("phase") in CLI_CRASH_CASES[name][0]) and same_transaction(record, stopped),
                     "CLI transaction changed or passed cutover")
                phase = phase if repairing else stopped["phase"]
            recovery = itself() if by_new_release else "home-start"
            ready = session.start("cli-restored", "old")
        else:
            child = session.identities[-1]
            if name == "staging":
                request = record["id"]
                processes.providers[child["pid"]] = child["start"]
            else:
                restart = record["restart"]
                phase, request = restart["phase"], restart["plan"]["request_id"]
                child = cli_process_identity(restart["pid"])
                candidate = manifest["files"][manifest["publications"]["new"]["binary"]]
                # An in-place executable path is the same for both releases.
                need(digest(binary) == candidate["sha256"], "installed candidate Runtime hash differs")
                need(child and child["parent"] == proc.pid and child["group"] == child["pid"]
                     and child["start"] == restart["process_start"] and cli_executable_matches(child["pid"], binary, candidate)
                     and cli_private_json(journal) == record, "candidate birth or restart phase changed")
                session.identities.append(child)
                processes.providers[child["pid"]] = child["start"]
                processes.observe_providers(child["pid"])
            if name == "automatic":
                need(processes.signal_process(child["pid"], signal.SIGKILL, child["start"]), "candidate exited before kill")
                ready = session.wait_ready("old", request)
                # The controller publishes restored before it retires the request.
                deadline = time.monotonic() + 5
                while (controller / "active-request.json").exists():
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        break
                    time.sleep(min(.05, remaining))
            else:
                kill_group(proc)
                # Each census runs ps with a 5 s timeout. Pace retries within the 35 s group wait.
                deadline = time.monotonic() + 35
                while any(row["group"] == child["group"] for row in cli_census()):
                    remaining = deadline - time.monotonic()
                    need(remaining > 0, "owned Home child survived controller death")
                    time.sleep(min(.05, remaining))
                if name == "cold":
                    need(cli_private_json(journal) == record, "controller reached readiness before crash")
                    verify_backups(record)
                    recovery = "retained-controller"
                else:
                    stopped = cli_private_json(controller / "status.json")
                    need(stopped["id"] == request and stopped["phase"] in CLI_CRASH_CASES[name][0], "missed download")
                    phase = stopped["phase"]
                    if stable:
                        # The journal was there when the updater was stopped. If it is gone by now, the repair was quick.
                        pending = stopped_journal()
                        need(pending is None or pending["phase"] in (*CLI_BEFORE_RESTART, "recovering")
                             and same_transaction(record["journal"], pending), "staging transaction changed or reached the restart plan")
                    recovery = itself() if stable else staging_recovery(request)
                ready = session.start(name + "-restored", "old", request)
                if recovery == "retained-controller":
                    need("Finishing the interrupted Home restart" in processes.text(name + "-restored", "stderr"),
                         "Home skipped retained controller handoff")
        need(not (controller / "active-request.json").exists() and not any(
            path for parent in (binary.parent, data, data / "installation") for path in parent.glob(".elastos.update-*"))
            and cli_home_snapshot(manifest, home) == before, "crash recovery left pending work or changed user state")
        row = cli_confirm_rollback(home, roots, original, keeper, manifest["new"]["binary_sha256"])
        cli_verify_setup_support(root, cli_support_view(manifest, "old"), home)
        write(session.stages / ("restart-" + name + ".json"), {"generation": ready["generation"]})
        session.reached("data-" + name, 420, "browser did not verify " + name)
        session.observe_data(name)
        if name != "cli":
            session.reached(name + "-offer", 180, "same update missing after " + name)
        proof[name] = dict(row, phase=phase, sigkill=CLI_CRASH_CASES[name][1], recovery=recovery,
                           version=old, user_data_preserved=True)
        if name == "staging" and stable:
            proof[name]["journal_phase"] = record["journal"]["phase"]
    return proof


def cli_base58(raw):
    value, text = int.from_bytes(raw, "big"), ""
    while value:
        value, digit = divmod(value, 58)
        text = CLI_BASE58[digit] + text
    return "1" * (len(raw) - len(raw.lstrip(b"\0"))) + text


def cli_stored_apps(home_path):
    store = cli_path(home_path / CLI_DATA, CLI_BUNDLE_STORE)
    return files(store) if store.exists() else {}


def cli_refused_app(processes, manifest, home_path, command, label, folder, signature, says):
    """The Home refuses to take this app, says exactly this, and stores nothing."""
    kept = cli_stored_apps(home_path)
    result = command(label, ["stage-bundle", str(folder), "--signature", str(signature)])
    output = processes.text(label, "stderr") + processes.text(label)
    need(result["exit"] > 0 and not result["timed_out"] and says in output and cli_stored_apps(home_path) == kept,
         "the upgraded Home did not refuse the " + label.removeprefix("v3-bundle-") + " app"
         + cli_ci_stderr_detail(processes, manifest, label, "stage"))


def cli_publisher_ask(home_url, route, body):
    """What an install asks the running Home about the publisher of an app."""
    base = home_url.removesuffix("/home/")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    request = urllib.request.Request(base + "/api/home/publisher-trust/" + route, data=json.dumps(body).encode(), headers={
        "Content-Type": "application/json", "Origin": base, "Referer": home_url, "Sec-Fetch-Site": "same-origin"})
    with opener.open(request, timeout=30) as response:
        return cli_json_text(response.read(65536).decode())


def cli_sign_app(processes, manifest, home_path, command, home_url):
    """A publisher signs an app. Nobody has approved this publisher, so the Home refuses it. Home keeps one question for
    each publisher, and only its first asker is told the answer: the journey asks before the refused command does."""
    work = processes.output / "v3-signed-app"
    work.mkdir(mode=0o700)
    app, changed, signature = work / "app", work / "changed", work / "app.sig.json"
    shutil.copytree(CLI_SIGNED_APP, app)
    shutil.copytree(CLI_SIGNED_APP, changed)
    with (changed / "capsule.json").open("a") as stream:
        stream.write("\n")
    signed = command("v3-bundle-sign", ["sign-bundle", str(app), "--out", str(signature)])
    need(signed["exit"] == 0, "the upgraded Home could not sign an app")
    named = cli_json_text(processes.text("v3-bundle-sign"))
    secret = secrets.token_urlsafe(32)
    asked = cli_publisher_ask(home_url, "request", {
        "requester_secret": secret, "did": named["signer_did"], "app_name": "asks-nothing"})
    cli_refused_app(processes, manifest, home_path, command, "v3-bundle-untrusted", app, signature,
                    "Error: " + CLI_UNTRUSTED_SAYS.format(key=named["fingerprint"]))
    return SimpleNamespace(app=app, changed=changed, signature=signature, named=named,
                           question={"request_id": asked["request_id"], "requester_secret": secret})


def cli_publisher_approval(home_url, stages, browser, signed):
    """Wait for the owner's approval of this publisher, as an install does. The owner reads the key
    on Home's page and approves it with the passkey; then Home tells the asker so."""
    # The page reads this file as soon as it is there, so it appears whole.
    partial = stages / "publisher-request.json.partial"
    write(partial, {"fingerprint": signed.named["fingerprint"]})
    os.replace(partial, stages / "publisher-request.json")
    deadline = time.monotonic() + 240
    while browser.poll() is None and not (stages / "publisher-approved.json").exists() and time.monotonic() < deadline:
        time.sleep(.2)
    need((stages / "publisher-approved.json").exists(), "the owner could not approve the publisher on Home's page")
    answer = cli_publisher_ask(home_url, "claim", signed.question)
    need(answer.get("approved") is True, "Home did not confirm the owner's approval of the publisher")


def cli_run_signed_app(processes, manifest, command, named):
    """Home runs and is unlocked, so the app it took runs and ends well."""
    ran = command("v3-bundle-run", ["run", "--bundle", named["cid"]])
    need(ran["exit"] == 0, "the upgraded Home did not run the signed app"
         + cli_ci_stderr_detail(processes, manifest, "v3-bundle-run", "run"))
    ended = cli_json_text(processes.text("v3-bundle-run"))
    need(ended.get("cid") == named["cid"] and ended.get("ended") == "ok", "the signed app did not end well")
    return ended["ended"]


def cli_v3_protections(processes, manifest, home_path, command, before, did, signed):
    """With Home stopped on the upgraded release, use its own commands to check what v3
    adds: a changed app is refused, and the app of the publisher that the owner approved
    enters. The staged app then joins `before`, so the automatic rollback that follows must
    keep it. It runs later: a stopped Home with a passphrase starts nothing."""
    directory = home_path / CLI_DATA
    kept = before["preserved"]["data"].get(CLI_BUNDLE_STORE, {})
    need(cli_stored_apps(home_path) == kept, "the upgrade changed the staged apps")
    identity = command("v3-did", ["keys", "node-id"])
    need(identity["exit"] == 0 and processes.text("v3-did").strip() == did, "the upgrade changed this Home's identity")
    key = cli_path(directory, "identity/device.key").lstat()
    need(stat.S_ISREG(key.st_mode) and key.st_uid == os.geteuid() and stat.S_IMODE(key.st_mode) == 0o600,
         "the device key is not private to its owner")
    worker = cli_path(directory, "bin/elastos-component-worker")
    need(worker.is_file() and os.access(worker, os.X_OK), "the upgraded Home has no component worker")
    # Start it with the launcher's opening line, then close its input: it must report
    # ready and end cleanly. Home gives it apps and its confinement later (CORE-3).
    try:
        opened = subprocess.run([str(worker)], input=b'{"op":"launch_verified"}\n', capture_output=True,
                                env=cli_environment(home_path), cwd=home_path, timeout=30, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise ValueError("the installed component worker did not start") from error
    need(opened.returncode == 0 and opened.stdout == b'{"ready":true}\n',
         "the installed component worker did not start")
    trust = command("v3-trust-mode", ["config", "set", "dev_mode", "false"])
    config = Path(processes.text("v3-trust-mode").strip().removeprefix("Set dev_mode in "))
    # The owner's approval alone lets the app in, never a line in the settings.
    need(trust["exit"] == 0 and config == directory / "config.toml" and "trusted_keys" not in config.read_text(),
         "the upgraded Home keeps its settings somewhere else")
    cli_refused_app(processes, manifest, home_path, command, "v3-bundle-changed", signed.changed, signed.signature,
                    CLI_CHANGED_REFUSAL + ":")
    named = signed.named
    staged = command("v3-bundle-stage", ["stage-bundle", str(signed.app), "--signature", str(signed.signature)])
    need(staged["exit"] == 0 and cli_json_text(processes.text("v3-bundle-stage")).get("cid") == named["cid"],
         "the upgraded Home did not accept the signed app" + cli_ci_stderr_detail(processes, manifest, "v3-bundle-stage", "stage"))
    after = cli_home_snapshot(manifest, home_path)
    held = after["preserved"]["data"].pop(CLI_BUNDLE_STORE, {})
    rest = {**before, "preserved": {**before["preserved"], "data": {
        name: value for name, value in before["preserved"]["data"].items() if name != CLI_BUNDLE_STORE}}}
    added = set(held) - set(kept)
    need(added and all(name.startswith((named["cid"] + "/", named["cid"] + ".")) for name in added)
         and {name: held.get(name) for name in kept} == kept and after == rest,
         "staging an app changed another app, the installed release or user data")
    before["preserved"]["data"][CLI_BUNDLE_STORE] = held
    return {"admission": {"cid": named["cid"], "untrusted_refused": CLI_UNTRUSTED_REFUSAL,
                          "changed_refused": CLI_CHANGED_REFUSAL, "accepted": True},
            "key_custody": {"did_unchanged": True, "device_key_private": True},
            "workers": {"component_worker_installed": True, "component_worker_ready": True}, "app_kit": {}}


def cli_check_v3_migration(home):
    proof, message = home.get("v3_migration"), "missing or invalid v3 protections after the upgrade: "
    need(isinstance(proof, dict) and set(proof) == {"admission", "key_custody", "workers", "app_kit"}
         and all(isinstance(row, dict) for row in proof.values()), message + "groups")
    admission, keys, workers, apps = (proof[name] for name in ("admission", "key_custody", "workers", "app_kit"))
    need(isinstance(admission.get("cid"), str) and admission["cid"].startswith("baf")
         and admission.get("untrusted_refused") == CLI_UNTRUSTED_REFUSAL
         and admission.get("changed_refused") == CLI_CHANGED_REFUSAL
         and admission.get("accepted") is True and admission.get("kept_after_rollback") is True, message + "admission")
    need(keys.get("did_unchanged") is True and keys.get("device_key_private") is True
         and keys.get("locked") is False and keys.get("kek_backend") == CLI_KEY_BACKEND, message + "key custody")
    need(workers.get("did_provider_started") is True and workers.get("component_worker_installed") is True
         and workers.get("component_worker_ready") is True, message + "workers")
    need(apps.get("signed_app_ended") == "ok" and apps.get("library_document_stages")
         == sorted(("before", "rollback", "cutover", "next", "undo")), message + "apps")


def cli_publish_and_tell(publish, stages):
    """Publish, and then tell the page test in `stages` which release can be had. Before it the runner reads the whole
    installation and starts the publisher anew, which took more than two minutes on a busy machine. That is no time of Home's."""
    def published(phase):
        publish(phase)
        told = stages / "published.json"
        write(told.with_suffix(".tmp"), {"publication": phase})
        os.replace(told.with_suffix(".tmp"), told)
    return published


def cli_initial_home(processes, manifest, home_path, evidence=None, publish=None, root=None, recover=None, *, cli_only=False,
                     own=None, second=""):
    """Run the installed entrypoint; Runtime alone admits and owns its child. A real-runtime
    fixture then runs the supported update path through the pages (cli_home_system_journey)
    and undoes it, starting Home again on the first release with signed records. `own` is another journey on this Home,
    which gets these steps once Home is ready. `second` names a later Home of such a journey, whose files stand apart."""
    before = cli_home_snapshot(manifest, home_path)
    expected_metadata = cli_expected_installed_metadata(manifest, "old")
    need(before["installed_metadata"] in (None, expected_metadata), "initial Home installed metadata differs from signed old release")
    if before["installed_metadata"] is None:
        need(cli_legacy_installed_metadata(home_path) == expected_metadata, "initial Home legacy metadata differs from signed old release")
    # Initial Home may migrate the frozen installer's legacy signed pair once.
    before["installed_metadata"] = expected_metadata
    directory = home_path / CLI_DATA
    for value in ("http://localhost:8090/home/", "http://127.0.0.1:8090/home/"):
        cli_port_released(value)
    env = cli_environment(home_path)
    env["ELASTOS_CARRIER_MDNS"] = "0"
    if sys.platform == "darwin":
        env["TMPDIR"] = str(cli_home_temp_dir())
    opener = cli_path(directory, CLI_OPENER)
    binding = manifest["files"][manifest["consumer"]["files"][CLI_OPENER]]
    info = opener.lstat()
    need(digest(opener) == binding["sha256"] and stat.S_ISREG(info.st_mode) and info.st_nlink == 1
         and info.st_uid == os.geteuid() and stat.S_IMODE(info.st_mode) == 0o700, "initial Home opener differs")
    env["PATH"] = str(opener.parent) + ":" + env["PATH"]
    processes.roots[str(opener)] = {binding["sha256"]}
    if "previous" in manifest:
        # The published release copies its Runtime and a receipt of at most 256 KiB for its controller.
        disk = shutil.disk_usage(directory)
        needed = (home_path / ".local/bin/elastos").stat().st_size + 256 * 1024
        need(disk.free >= needed + CLI_PUBLISHED_RESERVE,
             "runner free disk " + str(disk.free) + " is below the published release's " + str(needed)
             + " bytes plus its 2 GB reserve, so its Home would start without the update controller")
    process, proof, failure, cleanup_failure, exit_code, identities = None, None, None, None, None, []
    evidence = {} if evidence is None else evidence
    binary = cli_runtime(home_path)
    label = second + ("cli-crash-home" if cli_only else "initial-home-start")
    stages = processes.output / (second + ("cli-system" if cli_only else "home-system")) if hasattr(processes, "output") else None
    if publish is not None and stages is not None:
        publish = cli_publish_and_tell(publish, stages)

    def head(release):
        return manifest["files"][manifest["publications"][release]["head"]]["cid"]

    def expect(release):
        publication = manifest["publications"][release]
        before.update(binary=manifest["files"][publication["binary"]]["sha256"],
                      components=manifest["files"][publication["components"]]["sha256"],
                      installed_metadata=cli_expected_installed_metadata(manifest, release))
        before["sources"]["sources"][0].update(installed_version=manifest[release]["version"], head_cid=head(release))

    def command(label, args):
        environment = env if args[0] == "home" else cli_environment(home_path)
        return processes.command([str(binary), *args], environment, home_path, label, timeout=300)

    def start(label, release, recovery_id=None):
        nonlocal process
        process = processes.spawn([str(binary), "home", "--browser"], env, home_path, label)
        return wait_ready(release, recovery_id)

    def wait_ready(release, recovery_id):
        deadline = time.monotonic() + 210
        while process.poll() is None and time.monotonic() < deadline:
            status_path = directory / "update-controller/status.json"
            if status_path.exists():
                status = cli_private_json(status_path)
                if (status.get("phase") == ("restored" if recovery_id else "ready")
                        and status.get("controller_pid") == process.pid and status.get("id") == recovery_id):
                    ready = cli_observe_initial_home(processes, manifest, home_path, process, status, release, recovery_id)
                    identities.extend((ready["controller"], ready["host"]))
                    return ready
            time.sleep(.2)
        raise ValueError("installed Home did not reach controller readiness")

    def stop():
        if process.poll() is None:
            processes.signal_process(process.pid, signal.SIGTERM, group=True)
        return process.wait(timeout=35)

    def released():
        for identity in identities:
            need(cli_process_identity(identity["pid"]) is None, "initial Home process survives shutdown")
        groups = {identity["group"] for identity in identities}
        need(not any(row["group"] in groups for row in cli_census()), "initial Home owned process group survives shutdown")
        need(not (directory / "gateway-runtime-coords.json").exists()
             and lock_state(directory / "host-process.lock") == "released"
             and lock_state(directory / "update-controller/controller.lock") == "released",
             "initial Home coordinates or ownership survive shutdown")
        need(not any((directory / "gateway-owned-runtimes").rglob("*.json")), "initial Home owned child record survives shutdown")
        for value in (proof["home_url"], "http://127.0.0.1:8090/home/", proof["api_url"]):
            cli_port_released(value)

    def restart(name, label, release):
        """Start Home on the installed release; the browser reopens it when it sees this file."""
        ready = start(label, release)
        write(stages / ("restart-" + name + ".json"), {"version": manifest[release]["version"], "generation": ready["generation"]})
        return ready

    user_data, home_did = {}, None
    existing = set(directory.glob(".tmp*"))

    def recover_home():
        request, stage, phase, target = cli_interrupt_update(process, directory, manifest, stop, existing)
        need(digest(binary) == before["binary"], "interruption missed cutover")
        released()
        ready = start("rollback-home-start", "old", request)
        need(not stage.exists() and not (directory / "update-controller/active-request.json").exists()
             and not any(binary.parent.glob(".elastos.update-*")), "Home retained interrupted update files")
        evidence["interruption"] = proof["interruption"] = {"phase": phase, "staged": target, "cleaned": True}
        need(ready["generation"] != proof["generation"] and cli_home_snapshot(manifest, home_path) == before,
             "pre-cutover recovery changed the installation or data")
        cli_verify_setup_support(root, cli_support_view(manifest, "old"), home_path)

    def observe_data(name):
        cli_check_sentinels(manifest, directory)
        if name in ("cutover", "next", "undo"):
            cli_check_v3_data(before["preserved"]["data"], cli_home_snapshot(manifest, home_path)["preserved"]["data"],
                              cutover=name == "cutover")
        row = cli_private_json(stages / ("data-" + name + ".json"), limit=CLI_DATA_ROW)
        checked = {**row, "sentinels_match": True}
        cli_check_data_row(name, checked)
        if name in CLI_CRASH_CASES:
            need(checked == user_data["before"], "recovered Home user data differs at " + name)
        else:
            user_data[name] = checked

    def crashes(reached):
        session = SimpleNamespace(current=lambda: process, start=start, wait_ready=wait_ready, stop=stop,
                                  released=released, command=command, identities=identities, stages=stages,
                                  reached=reached, observe_data=observe_data, publish=publish, cli_only=cli_only)
        proof["crash_rollback"] = recover(processes, manifest, home_path, root, session)
        if CLI_NEVER_READY in manifest and not cli_only:
            # The first update that the published release is offered can be the broken one.
            browser = next(proc for proc in processes.processes if proc.label == "home-system")
            proof["never_ready_first"] = never_ready(browser, "old", CLI_NEVER_READY + "-first", "before")
            publish("new")
            reached(CLI_NEVER_READY + "-first-again", 240, "the published release did not offer the good update after the broken one")

    def post_update_rollback(browser):
        # One approved retry after Undo runs under this source's retained controller.
        # Observe its journal for at most 420 s, then time the crash to the restored status.
        def v3_data():
            return cli_check_v3_data(before["preserved"]["data"], cli_home_snapshot(manifest, home_path)["preserved"]["data"])

        v3_data()
        publish(CLI_SYSTEM_PHASE)
        plan, started, journal = cli_crash_candidate(processes, manifest, binary, process, browser)
        while process.poll() is None and time.monotonic_ns() - started <= CLI_CRASH_RETURN_SECONDS * 1_000_000_000:
            status = cli_private_json(directory / "update-controller/status.json")
            if status["id"] == plan["request_id"] and status["phase"] == "restored":
                break
            time.sleep(.05)
        else:
            raise ValueError(f"previous Home did not return within {CLI_CRASH_RETURN_SECONDS} seconds")
        elapsed = (time.monotonic_ns() - started + 999999) // 1000000
        ready = cli_observe_initial_home(processes, manifest, home_path, process, status, "new", plan["request_id"],
                                         failed=CLI_SYSTEM_PHASE)
        identities.append(ready["host"])
        receipt = cli_private_json(directory / "update-controller/last-rollback.json")
        need(elapsed <= CLI_CRASH_RETURN_SECONDS * 1000 and receipt == {"event": "update.rollback.automatic", "request_id": plan["request_id"],
             "generation": ready["generation"], "from": plan["candidate_version"], "to": plan["previous_version"]}
             and not journal.exists() and cli_home_snapshot(manifest, home_path) == before,
             "automatic rollback proof differs")
        cli_verify_setup_support(root, cli_support_view(manifest, "new"), home_path)
        write(stages / "restart-crash.json", {"generation": ready["generation"]})
        need(browser.wait(timeout=420) == 0 and cli_private_json(stages / "data-crash.json", CLI_DATA_ROW)
             == cli_private_json(stages / "data-undo.json", CLI_DATA_ROW), "Home lost account data during automatic rollback")
        return {"event": receipt["event"], "from": receipt["from"], "to": receipt["to"], "elapsed_ms": elapsed,
                "authenticated_health": ready["authenticated_health"], "preserved": True,
                "v3_paths": v3_data()}

    def fresh_start():
        """Stop Home and start it again, as System asked the owner to."""
        need(stop() == 0, "Home did not stop cleanly before its fresh start")
        released()
        restart("fresh-start", "fresh-home-start", "new")

    def never_ready(browser, release, name, same_as):
        """The owner approves a signed release whose Home never becomes ready. Nobody stops it here: the
        updater beside Home gives up on it and starts the release before again. First that is the published
        release and its updater, in a Home without a passphrase; later this source's, started afresh, with one."""
        current = release == "new"
        def v3_data():
            return cli_check_v3_data(before["preserved"]["data"], cli_home_snapshot(manifest, home_path)["preserved"]["data"])

        if current:
            v3_data()
        publish(CLI_NEVER_READY)
        plan, started, journal = cli_crash_candidate(processes, manifest, binary, process, browser, CLI_NEVER_READY, kill=False, previous=release)
        deadline = time.monotonic() + 300
        while True:
            status = cli_private_json(directory / "update-controller/status.json")
            if status["id"] == plan["request_id"] and status["phase"] in ("restored", "updated", "failed", "recovery_required"):
                break
            need(process.poll() is None and browser.poll() is None and time.monotonic() < deadline,
                 "Home did not return by itself from a release that never became ready; its updater says " + str(status["phase"]))
            time.sleep(.1)
        elapsed = (time.monotonic_ns() - started + 999999) // 1000000
        need(status["phase"] == "restored" and status["message"] == cli_never_ready_status(manifest[release]["version"]),
             "after a release that never became ready the updater says " + status["phase"] + ": " + status["message"])
        ready = cli_observe_initial_home(processes, manifest, home_path, process, status, release, plan["request_id"],
                                         failed=CLI_NEVER_READY)
        identities.append(ready["host"])
        # The published updater writes no such record.
        need(not current or cli_private_json(directory / "update-controller/last-rollback.json") == {
            "event": "update.rollback.automatic", "request_id": plan["request_id"], "generation": ready["generation"],
            "from": plan["candidate_version"], "to": plan["previous_version"]}, "the record of the automatic return differs")
        need(not journal.exists(), "the automatic return left its journal behind")
        need(cli_home_snapshot(manifest, home_path) == before, "the automatic return changed user data or installed another release")
        cli_verify_setup_support(root, cli_support_view(manifest, release), home_path)
        write(stages / ("controller-" + name + ".json"), {"generation": ready["generation"]})
        wait = time.monotonic() + 420
        data = stages / ("data-" + name + ".json")
        while browser.poll() is None and not data.exists() and time.monotonic() < wait:
            time.sleep(.2)
        need(data.exists() and cli_private_json(data, CLI_DATA_ROW) == cli_private_json(stages / ("data-" + same_as + ".json"), CLI_DATA_ROW),
             "Home lost account data when it returned by itself" + cli_ci_stderr_detail(processes, manifest, "home-system", "System"))
        return {"from": plan["candidate_version"], "to": plan["previous_version"], "elapsed_ms": elapsed,
                "authenticated_health": ready["authenticated_health"], "preserved": True,
                "system": cli_json(stages / (name + ".json")),
                **({"event": "update.rollback.automatic", "v3_paths": v3_data()} if current else {})}

    def undo(browser):
        """Refuse a plain downgrade, then Undo to the signed release with the same data
        and account. Check the signed and unsigned older releases while Home runs."""
        written = cli_path(directory, "state/written-after-update")
        written.write_text(os.urandom(16).hex() + "\n")
        written.chmod(0o600)
        before["preserved"]["data"]["state"]["written-after-update"] = digest(written)
        signed = cli_sign_app(processes, manifest, home_path, command, proof["home_url"])
        cli_publisher_approval(proof["home_url"], stages, browser, signed)
        need(stop() == 0, "Home did not stop cleanly before Undo")
        released()
        need(cli_home_snapshot(manifest, home_path) == before, "Home stop changed the updated installation or user data")
        # The publisher now offers the older release, as an accidental downgrade would.
        publish("old")
        refused = command("undo-plain-update", ["update", "--yes"])
        need(refused["exit"] != 0 and "older than installed release" in processes.text("undo-plain-update", "stderr")
             + processes.text("undo-plain-update") and cli_home_snapshot(manifest, home_path) == before,
             "a plain update to the older release was not refused unchanged")
        # Undo to that release would leave the owner's locked keys behind, so it changes nothing at all.
        def everything():
            return cli_rollback_release_snapshot(home_path, (binary.parent, directory))

        kept = everything()
        sentence = cli_passphrase_undo_refusal(manifest[CLI_SYSTEM_PHASE]["version"], manifest["old"]["version"])
        closed = command("undo-closed-home", ["update", "--rollback-to", head("old"), "--yes"])
        need(closed["exit"] == 1 and closed["timed_out"] is False and sentence in
             (processes.text("undo-closed-home", "stderr") + processes.text("undo-closed-home")),
             "Undo to a release that cannot open this Home's keys was not refused in plain words"
             + cli_ci_stderr_detail(processes, manifest, "undo-closed-home", "Undo"))
        after = everything()
        changed = sorted(path for path in kept.keys() | after.keys() if kept.get(path) != after.get(path))
        need(not changed, "a refused Undo changed " + ", ".join(changed[:5]))
        publish("new")
        rollback = command("undo-rollback", ["update", "--rollback-to", head("new"), "--yes"])
        need(cli_success(processes, "undo-rollback", rollback) and "Rollback plan" in processes.text("undo-rollback"),
             "explicit Undo failed; command exit " + str(rollback["exit"]) + cli_ci_stderr_detail(processes, manifest, "undo-rollback", "Undo"))
        version = command("undo-version", ["--version"])
        need(version["exit"] == 0 and processes.text("undo-version") == "elastos " + manifest["new"]["version"] + "\n",
             "Undo did not restore the previous Runtime")
        expect("new")
        need(cli_home_snapshot(manifest, home_path) == before, "Undo changed user data or installed another release")
        cli_verify_setup_support(root, cli_support_view(manifest, "new"), home_path)
        protections = proof["v3_migration"] = cli_v3_protections(processes, manifest, home_path, command, before, home_did, signed)
        ready = restart("undo", "undo-home-start", "new")
        deadline = time.monotonic() + 420
        while browser.poll() is None and not (stages / "undone.json").exists() and time.monotonic() < deadline:
            time.sleep(.2)
        need((stages / "undone.json").exists(),
             "Home did not reconnect the same account and preference on the previous release"
             + cli_ci_stderr_detail(processes, manifest, "home-system", "System"))
        observe_data("undo")
        need(cli_home_snapshot(manifest, home_path) == before, "the previous release changed data written after the update")
        lock = command("v3-lock-status", ["security", "status"])
        need(lock["exit"] == 0, "the upgraded Home did not report its key status"
             + cli_ci_stderr_detail(processes, manifest, "v3-lock-status", "security status"))
        state = cli_json_text(processes.text("v3-lock-status"))
        need(state.get("locked") is False and state.get("kek_backend") == CLI_KEY_BACKEND,
             "the upgraded Home reported unusable keys")
        protections["key_custody"].update(locked=False, kek_backend=state["kek_backend"])
        protections["app_kit"]["signed_app_ended"] = cli_run_signed_app(processes, manifest, command, signed.named)
        need(cli_home_snapshot(manifest, home_path) == before, "running the signed app changed the installed release or user data")

        def refused_rollback(phase, label, boundary):
            publish(phase)
            release_before = cli_rollback_release_snapshot(home_path)
            result = command(label, ["update", "--rollback-to", head(phase), "--yes"])
            need(result["exit"] != 0 and result["timed_out"] is False and boundary in
                 (processes.text(label, "stderr") + processes.text(label)),
                 label + " did not report " + boundary + cli_ci_stderr_detail(processes, manifest, label, "Undo"))
            if phase == CLI_UNSIGNED_ROLLBACK:
                need("Fetching release:" not in processes.text(label), "unsigned head reached the release download")
            need(cli_rollback_release_snapshot(home_path) == release_before, label + " changed installed release or recovery files")
            status = cli_private_json(directory / "update-controller/status.json")
            still_ready = cli_observe_initial_home(processes, manifest, home_path, process, status, "new")
            need(still_ready == ready, label + " changed the running Home")
            return {**result, "version": manifest["old"]["version"], "head_cid": head(phase),
                    "boundary": boundary, "release_files_unchanged": True, "home_kept": True}

        legacy = refused_rollback("old", "undo-pre-records", cli_passphrase_undo_refusal(
            manifest["new"]["version"], manifest["old"]["version"]))
        unsigned = refused_rollback(CLI_UNSIGNED_ROLLBACK, "undo-unsigned-rollback", CLI_UNSIGNED_REFUSAL)
        return {"status": "passed", "from": manifest[CLI_SYSTEM_PHASE]["version"],
                "version": manifest["new"]["version"], "head_cid": head("new"),
                "refused_plain_update": {"boundary": "older than installed release", **refused}, "rollback": rollback,
                "refused_pre_records": legacy, "refused_unsigned_rollback": unsigned,
                "refused_closed_home": {**closed, "version": manifest["old"]["version"], "head_cid": head("old"),
                                        "boundary": sentence, "home_files_unchanged": True},
                "readiness": {key: ready[key] for key in ("generation", "controller_sha256", "authenticated_health")},
                "user_data": {"before_update": sorted(relative for group in before["preserved"].values() for relative in group),
                              "after_update": ["state/written-after-update", CLI_BUNDLE_STORE + "/" + protections["admission"]["cid"]]},
                "account": {"written": cli_json(stages / "post-update-item.json"), "after_undo": cli_json(stages / "undone.json")}}

    try:
        if manifest["proof_kind"] == "real-runtime" and not cli_only:
            need(command(second + "previous-did", ["keys", "node-id"])["exit"] == 0, "the published release did not show its identity")
            home_did = processes.text(second + "previous-did").strip()
        proof = start(label, "old")
        need(cli_home_snapshot(manifest, home_path) == before, "initial Home changed installed trust, identity or preserved data")
        if own is not None:
            proof["own"] = own(SimpleNamespace(proof=proof, before=before, env=env, stages=stages, publish=publish, head=head,
                                               expect=expect, command=command, start=start, wait_ready=wait_ready, stop=stop,
                                               released=released, restart=restart, recover_home=recover_home, identities=identities,
                                               current=lambda: process, never_ready=never_ready,
                                               post_update_rollback=post_update_rollback))
        elif cli_only:
            cli_home_system_journey(processes, manifest, home_path, publish, root, observe_data, recover_home, crashes, True)
        elif manifest["proof_kind"] == "real-runtime":
            need(callable(recover), "installed System journey requires pre-cutover recovery")
            proof["system"], browser = cli_home_system_journey(processes, manifest, home_path, publish, root,
                                                               observe_data, recover_home, crashes, fresh_start=fresh_start)
            identities.extend((proof["system"]["published_system"]["host"], proof["system"]["host"]))
            # The System update replaced the installed release; shutdown must keep exactly that.
            expect(CLI_SYSTEM_PHASE)
            cli_verify_setup_support(root, cli_support_view(manifest, "new"), home_path)
            proof["undo"] = undo(browser)
            if CLI_NEVER_READY in manifest and "new" in cli_meets_never_ready():
                proof["never_ready"] = never_ready(browser, "new", CLI_NEVER_READY, "undo")
            proof["post_update_rollback"] = post_update_rollback(browser)
            proof["contact_message"] = cli_json(stages / "contact-message.json")
            proof["seen_by_person"] = cli_json(stages / "looks.json")
            user_data["localhost_file_sha256_matches"] = all(
                row["localhost_file_sha256"] == CLI_DOCUMENT_SHA256 for row in user_data.values())
            cli_check_user_data(user_data, proof["system"]["stages"])
            proof["user_data_zero_loss"] = user_data
            # The rollback above compared the staged app's files with `before`.
            protections = proof["v3_migration"]
            protections["admission"]["kept_after_rollback"] = protections["admission"]["cid"] + ".sig.json" in before[
                "preserved"]["data"][CLI_BUNDLE_STORE]
            protections["workers"]["did_provider_started"] = proof["system"]["did_provider_started"]
            protections["app_kit"]["library_document_stages"] = sorted(
                name for name, row in user_data.items() if isinstance(row, dict))
    except Exception as error:
        failure = error
        # Before the stop below rewrites controller status: the failed start as it was.
        evidence["diagnostics"] = cli_failure_diagnostics(processes, manifest, [home_path], "at-failure")
    finally:
        try:
            if process is not None:
                exit_code = stop()
        except Exception as error:
            cleanup_failure = error
    evidence["controller_exit"] = exit_code
    if hasattr(processes, "output"):
        try:
            for stream in ("stdout", "stderr"):
                evidence["controller_" + stream + "_sha256"] = digest(processes.output / (label + "." + stream))
        except OSError:
            if cleanup_failure is None:
                cleanup_failure = ValueError("initial Home log evidence is unavailable")
    if failure is not None or cleanup_failure is not None or exit_code != 0:
        detail = cli_safe_error(failure, processes) if failure is not None else "installed Home controller did not stop cleanly"
        detail += "; controller exit " + str(exit_code)
        if cleanup_failure is not None:
            detail += "; cleanup: " + cli_safe_error(cleanup_failure)
        detail += cli_ci_stderr_detail(processes, manifest, label, "controller")
        raise ValueError(detail) from failure
    need(proof is not None, "initial Home readiness proof is absent")
    released()
    need(cli_home_snapshot(manifest, home_path) == before, "Home shutdown changed installed trust, identity or preserved data")
    proof["desktop_opener"] = {"suppressed": True, "sha256": binding["sha256"], "manual_ux": "requires operator acceptance"}
    proof.update({key: value for key, value in evidence.items() if key.startswith("controller_")})
    proof["cleanup"] = {"controller_exit": process.returncode, "reaped": True, "groups_absent": True,
                        "ports_released": True, "locks_released": True, "coordinates_removed": True, "data_preserved": True}
    return proof


def cli_home_system_journey(processes, manifest, home_path, publish, root, observe_data, recover, crashes, cli_only=False,
                            fresh_start=None):
    """Through the real pages, the supported update path from the published release:
    create the first account and see Home up to date; the published release's System installs
    this source although its support changed and Home reconnects; this source's System
    refuses a tampered offer, shows the install command for a release with a component kind it
    does not know, applies the next release and reconnects; the account stores a preference and
    the browser stays open for Undo."""
    need(publish is not None, "installed System journey requires the fixture publisher")
    node = shutil.which("node")
    need(node is not None and "PLAYWRIGHT_BROWSERS_PATH" in os.environ, "installed System journey requires Node and Playwright")
    label = "cli-system" if cli_only else "home-system"
    output = processes.output / label
    output.mkdir(mode=0o700)
    env = cli_environment(home_path)
    env.update(PLAYWRIGHT_BROWSERS_PATH=os.environ["PLAYWRIGHT_BROWSERS_PATH"],
               HOME_VIRTUAL_AUTH_PROFILE=str(output / "browser-profile"), HOME_VIRTUAL_AUTH_CLEANUP="0",
               HOME_VIRTUAL_AUTH_SHELL_SWITCH="0", HOME_VIRTUAL_AUTH_UPDATE_DIR=str(output),
               HOME_VIRTUAL_AUTH_UPDATE_VERSIONS=" ".join(manifest[name]["version"] for name in ("old", "new", CLI_SYSTEM_PHASE)),
               HOME_VIRTUAL_AUTH_UPDATE_ROLLBACK="1", HOME_VIRTUAL_AUTH_CRASH="cli" if cli_only else "system",
               HOME_VIRTUAL_AUTH_CRASH_ROLLBACK="1",
               HOME_VIRTUAL_AUTH_UPDATE_INSTALL_COMMAND=CLI_INSTALL_COMMAND,
               HOME_VIRTUAL_AUTH_UPDATE_CONTACT=str(processes.output / CLI_CONTACT))
    if CLI_NEVER_READY in manifest:
        # The first broken release meets the old updater, the second one this source's.
        env["HOME_VIRTUAL_AUTH_UPDATE_NEVER_READY"] = "\n".join(
            cli_never_ready_status(manifest[name]["version"]) if name in cli_meets_never_ready() else "" for name in ("old", "new"))
    if os.environ.get("NODE_PATH"):  # where a machine without this checkout's own node_modules keeps Playwright
        env["NODE_PATH"] = os.environ["NODE_PATH"]
    browser = processes.spawn([node, str(Path(__file__).with_name("home-passkey-virtual-auth-smoke.mjs"))],
                              env, home_path, label)
    binary = home_path / ".local/bin/elastos"
    status_path = home_path / CLI_DATA / "update-controller/status.json"
    coords_path = home_path / CLI_DATA / "gateway-runtime-coords.json"
    source = lambda: source_for_home(home_path)["installed_version"]  # noqa: E731
    binaries = {name: manifest["files"][manifest["publications"][name]["binary"]]
                for name in ("old", "new", CLI_SYSTEM_PHASE, *([CLI_NEVER_READY] if CLI_NEVER_READY in manifest else []))}
    # Updates replace the installed executable while its processes are owned.
    for path in (binary, home_path / CLI_DATA / "update-controller/runtime"):
        processes.roots[str(path)] = {binding["sha256"] for binding in binaries.values()}

    def reached(stage, seconds, message, update=None):
        deadline = time.monotonic() + seconds
        result = output / (stage + ".json")
        if update:
            name, version = update
            signal = output / ("controller-" + name + ".json")

            def failure(observed):
                return ValueError(message + f"; expected controller updated {version}, observed {observed}, "
                                  f"browser stage {stage} absent or stopped"
                                  + cli_ci_stderr_detail(processes, manifest, label, "System"))

            def controller_state():
                try:
                    status = cli_private_json(status_path)
                    return status["phase"], status["current_version"]
                except FileNotFoundError:
                    return None
                except (ValueError, KeyError, TypeError) as error:
                    raise failure("invalid status") from error

        while browser.poll() is None and not result.exists() and time.monotonic() < deadline:
            # A System frame can disappear while Home restarts. Only the controller
            # knows when this release has finished. The browser still proves the account.
            if update and not signal.exists() and controller_state() == ("updated", version):
                write(signal, {"version": version})
            time.sleep(.2)
        if not result.exists() or (browser.poll() is not None and stage != "data-cli"):
            if update:
                state = controller_state()
                raise failure(f"{state[0]} {state[1]}" if state else "status absent")
            raise ValueError((cli_not_compared(output.with_name(label + ".stderr"), stage) or message)
                             + cli_ci_stderr_detail(processes, manifest, label, "System"))

    def installed(release):
        return digest(binary) == binaries[release]["sha256"] and source() == manifest[release]["version"]

    reached("up-to-date", 240, "installed Home sign-up or up-to-date System state failed")
    observe_data("before")
    publish("new")
    if cli_only:
        crashes(reached)
        need(browser.wait(timeout=90) == 0, "CLI recovery browser failed")
        return
    reached("new-offer", 180, "System did not offer the first update")
    recover()
    need(installed("old"), "pre-cutover recovery did not restore the published release")
    write(output / "restart-rollback.json", {"version": source()})
    reached("data-rollback", 420, "the restored Home did not keep user data")
    observe_data("rollback")
    reached("retry-offer", 180, "the restored Home did not offer the upgrade")
    crashes(reached)
    runtime_log = home_path / CLI_DATA / "update-controller/runtime.log"
    log_before = runtime_log.read_text(errors="replace")
    warnings_before = cli_provider_warnings_text(log_before)
    # The published release's System installs a release whose support changed (#246): it
    # stages it while Home runs, restarts Home once and the page reconnects the same account.
    write(output / "retry-ready.json", {"version": source()})
    reached("updated", 480, "the published release's System did not install the release with changed support and reconnect the same account",
            ("updated", manifest["new"]["version"]))
    reached("data-cutover", 300, "Home lost user data after cutover")
    observe_data("cutover")
    reached("looked-cutover", 300, "the person did not see their things on the screens of the updated Home")
    published = cli_private_json(status_path)
    published_host = cli_process_identity(published["host_pid"]) if published.get("host_pid") else None
    need(published["phase"] == "updated" and published["current_version"] == manifest["new"]["version"]
         and installed("new") and published_host is not None
         and cli_executable_matches(published_host["pid"], binary, binaries["new"]),
         "the published release's System did not restart Home on the new release")
    version = processes.command([str(binary), "--version"], cli_environment(home_path), home_path, "cutover-version")
    need(version["exit"] == 0 and processes.text("cutover-version") == "elastos " + published["current_version"] + "\n",
         "System cutover installed the wrong Runtime")
    processes.observe_providers(published_host["pid"])
    cli_verify_setup_support(root, cli_support_view(manifest, "new"), home_path)
    left = cli_old_helpers(home_path)
    need(not left, "System's update left a program of the release before, which the new one does not know: " + ", ".join(left))
    # alpha.6: the updated Runtime refused the installed protected-content providers
    # while System said "up to date". check-result requires `new` to be empty.
    warnings_after = cli_provider_warnings(home_path)
    log_after = runtime_log.read_text(errors="replace")
    new_log = log_after[len(log_before):] if log_after.startswith(log_before) else log_after
    did_provider_started = "did-provider capsule from " in new_log
    need(did_provider_started, "the updated Home did not start the confined DID helper")
    new_warnings = sorted(set(warnings_after) - set(warnings_before) | set(cli_provider_warnings_text(new_log)))
    need(not new_warnings, "the updated Home added provider warnings: " + "; ".join(new_warnings))
    # The owner has set a passphrase, and the updater beside Home is still the published
    # release's, which knows no passphrase. Home gives it nothing and names the way on.
    controller, keys = home_path / CLI_DATA / "update-controller", home_path / CLI_DATA / "ElastOS/System/Auth"

    def updater():
        return cli_private_json(controller / "receipt.json")["controller_sha256"]

    def only_wrapped():
        return (keys / "recovery-archive.key.enc").is_file() and not (keys / "recovery-archive.key").exists()

    need(updater() == binaries["old"]["sha256"] and only_wrapped(), "the published updater or the wrapped key is not in place")
    publish("tampered-binary")
    reached("updater-from-before", 330, "System gave a Home with a passphrase to the published updater, or did not say why not")
    need(not any((controller / name).exists() for name in ("request.json", "active-request.json"))
         and cli_private_json(status_path) == published and installed("new") and only_wrapped(),
         "a refused updater still got the update, or the keys changed")
    fresh_start()
    need(updater() == binaries["new"]["sha256"] and only_wrapped(), "a fresh start of Home did not bring its own updater")
    updater_from_before = {"update_kept_back": True, "keys_unchanged": True, "replaced_by_fresh_start": True}
    # This source's System refuses a tampered offer: the controller records the failure
    # while staging and the same Home process and generation keep running.
    home_before = {key: cli_private_json(coords_path)[key] for key in ("pid", "generation")}
    reached("refused", 330, "System did not refuse the tampered fixture plainly")
    refusal = cli_private_json(status_path)
    need(refusal["phase"] == "failed", "the controller did not record the tampered release as refused")
    need({key: cli_private_json(coords_path)[key] for key in ("pid", "generation")} == home_before,
         "a refused release restarted Home")
    need(installed("new"), "refused update changed the installed release")
    # A signed release with a component kind this Runtime does not know needs the publisher's
    # install command (#89): System shows it, not the refusal, and the same Home keeps the
    # installed release, its trust and support, and writes no file for the newer kind.
    data = home_path / CLI_DATA
    support = ("bin", "tools/" + CLI_FUTURE_COMPONENT, *(root for root in CLI_RELEASE_SUPPORT if root.startswith("capsules/")))

    def kept():
        # Per root, not the whole data directory: the running Home writes its logs and state there.
        return {**cli_home_snapshot(manifest, home_path), **{root: files(data / root) for root in support}}

    cli_install_gateway(home_path, True)
    before_installer = kept()
    publish(CLI_INSTALLER_CASE)
    reached("installer-required", 480, "System did not show the install command for a release with an unknown component kind")
    installer = cli_private_json(status_path)
    installer_required = {"phase": installer["phase"], "message": installer["message"],
                          "home_kept": {key: cli_private_json(coords_path)[key] for key in ("pid", "generation")} == home_before
                          and installed("new"),
                          "support_unchanged": kept() == before_installer}
    need(installer["phase"] == "failed" and CLI_INSTALL_COMMAND in installer["message"] and "not valid" not in installer["message"],
         "the controller did not record that the release needs the install command")
    need(installer_required["home_kept"], "a release that needs the install command restarted Home or changed the installed release")
    need(installer_required["support_unchanged"], "a release that needs the install command changed the installed trust or support")
    # The next release's update writes these gateways back; Undo and shutdown compare sources.json.
    cli_install_gateway(home_path, False)
    publish(CLI_SYSTEM_PHASE)
    reached("post-update-item", 420, "System did not update to the next release, reconnect and store the account preference",
            ("next-updated", manifest[CLI_SYSTEM_PHASE]["version"]))
    observe_data("next")
    status = cli_private_json(status_path)
    host = cli_process_identity(status["host_pid"]) if status.get("host_pid") else None
    need(status["phase"] == "updated" and status["current_version"] == manifest[CLI_SYSTEM_PHASE]["version"]
         and installed(CLI_SYSTEM_PHASE) and host is not None
         and cli_executable_matches(host["pid"], binary, binaries[CLI_SYSTEM_PHASE]), "controller did not restart Home on the next release")
    processes.observe_providers(host["pid"])
    reached("looked-next", 300, "the person did not see their things on the screens after the next update")
    stages = ("up-to-date", "new-offer", "updated", "updater-offer", "updater-from-before", "tampered-offer", "refused", "installer-offer", "installer-required",
              "next-offer", "next-updated", "post-update-item")
    stages += ("retry-offer",)
    return {"stages": {name: cli_json(output / (name + ".json")) for name in stages}, "host": host,
            "published_system": {"phase": published["phase"], "from": manifest["old"]["version"],
                                 "to": published["current_version"], "host": published_host},
            "installer_required": installer_required,
            "updater_from_before": updater_from_before,
            "did_provider_started": did_provider_started,
            "provider_warnings": {"before": warnings_before, "after": warnings_after,
                                  "new": new_warnings}}, browser


def cli_json_text(text):
    """The one JSON object a command printed."""
    value = json.loads(text)
    need(isinstance(value, dict), "command did not print one JSON object")
    return value


def cli_provider_warnings(home_path):
    """Provider warnings and errors in the controller's Home log. Older controllers truncate it per
    start; newer ones append each start under a header, so a set difference against an earlier
    read still names only the warnings of the starts since then."""
    text = (home_path / CLI_DATA / "update-controller/runtime.log").read_text(errors="replace")
    return cli_provider_warnings_text(text)


def cli_provider_warnings_text(text):
    lines = (re.sub(r"\x1b\[[0-9;]*m", "", line) for line in text.splitlines())
    return sorted({match[1].strip() for line in lines
                   if "provider" in line and (match := re.search(r"\b(?:WARN|ERROR)\b(.*)", line))} - set(CLI_NO_CHAIN_HELPER))


# The person's commands on the default Ubuntu account; Popen applies it in the child only.
CLI_UBUNTU_UMASK = 0o002


def cli_linux_home(processes, manifest, home_path, evidence, env, label, umask=-1):
    """Start the installed Home, check the version and served page, then stop it."""
    process = processes.spawn([str(home_path / ".local/bin/elastos"), "home", "--browser", "--no-open"], env, home_path, label, umask=umask)
    try:
        status_path, deadline, ready = home_path / CLI_DATA / "update-controller/status.json", time.monotonic() + 150, None
        while ready is None and process.poll() is None and time.monotonic() < deadline:
            status = cli_private_json(status_path) if status_path.exists() else {}
            if status.get("phase") == "ready" and status.get("controller_pid") == process.pid:
                ready = cli_observe_initial_home(processes, manifest, home_path, process, status, "new", no_open=True)
            else:
                time.sleep(.2)
        need(ready is not None and ready["authenticated_health"], label + " did not start"
             + cli_ci_stderr_detail(processes, manifest, label, "Home"))
        evidence["home"] = {"generation": ready["generation"], "authenticated_health": True, "no_open": True}
    finally:
        if process.poll() is None:
            processes.signal_process(process.pid, signal.SIGTERM, group=True)
        evidence["home_exit"] = process.wait(timeout=35)
    need(evidence["home_exit"] == 0, label + " did not stop cleanly")


def cli_engine_recovery(processes, root, manifest, home_path, steps):
    """The last model is gone, but its engine remains. Follow the one-time install
    instructions in UPGRADE_FROM_2.0.2.md on a separate, stopped Home."""
    home_path.mkdir(mode=0o700)
    data, binary = home_path / CLI_DATA, home_path / ".local/bin/elastos"
    publications = manifest["publications"]
    processes.roots[str(binary)] = {manifest["files"][publications[side]["binary"]]["sha256"] for side in ("old", "new")}

    def installed(side):
        for key, path in (("binary", binary), ("components", data / "components.json"), ("catalogue", data / "model-catalog.json")):
            need(digest(path) == manifest["files"][publications[side][key]]["sha256"], "engine recovery: wrong " + key)
        component = cli_json(data / "components.json")["external"]["llama-server"]
        info = cli_platform_entry(component, "linux-amd64")
        bundle = cli_path(data, info["install_path"])
        program = cli_path(bundle, info["binary_path"])
        receipt = cli_json(bundle / ".elastos-engine.json")
        checksum = "sha256:" + digest(program)
        need(receipt["archive_sha256"] == info["checksum"] and receipt["platform"] == "linux-amd64"
             and receipt["version"] == component["version"] and os.access(program, os.X_OK)
             and stat.S_IMODE(bundle.stat().st_mode) == 0o500
             and any(row["path"] == info["binary_path"] and row["sha256"] == checksum for row in receipt["entries"]),
             "engine recovery: installed engine differs from its receipt")
        if side == "old":
            published = cli_json(root / manifest["previous"]["published_components"])
            need(info["checksum"] == cli_platform_entry(published["external"]["llama-server"], "linux-amd64")["checksum"],
                 "engine recovery: this is not the published engine")
        else:
            need(checksum == info["executable_checksum"], "engine recovery: wrong replacement executable")
        return info["install_path"], checksum.removeprefix("sha256:")

    steps.phase("old")
    need(cli_success(processes, "engine-install", steps.install(home_path, "engine-install", "old")),
         "engine recovery: previous install failed")
    # On 2.0.2, --with alone selects only the named component.
    steps.setup(home_path, "engine-setup", "old", extra=["--profile", "home", "--with", "llama-server"])
    old_path, before = installed("old")
    document = data / "state/engine-document.txt"
    document.parent.mkdir(exist_ok=True)
    document.write_bytes(b"My Home upgrade document.\n")
    steps.phase("new")
    reply = steps.install(home_path, "engine-recovery", "new", with_setup=True)
    need(cli_success(processes, "engine-recovery", reply), "install command failed with an existing engine")
    cli_verify_setup_support(root, cli_support_view(manifest, "new"), home_path)
    new_path, after = installed("new")
    need(old_path == new_path and before != after, "install command did not replace the existing engine")
    evidence = {}
    env = dict(cli_environment(home_path), ELASTOS_CARRIER_MDNS="0")
    cli_linux_home(processes, manifest, home_path, evidence, env, "engine-home")
    need(digest(document) == CLI_DOCUMENT_SHA256, "engine recovery changed the document")
    return {**reply, **evidence, "status": "passed", "before": before, "after": after, "document_sha256": digest(document)}


def cli_ubuntu_layout(processes, manifest, home_path, evidence, steps):
    """The default Ubuntu/Jetson account (#368): umask 002 leaves ~/.local and its bin and
    share folders group-writable. This source's installer installs there and leaves those
    folders as they were, Home starts and answers authenticated health, and a CLI update
    applies the release after this one and keeps this Home's config and data. Only the
    person's commands run with umask 002; the observer's own writes keep its 077."""
    shared = [home_path / folder for folder in (".local", ".local/bin", ".local/share")]
    for path in shared:
        path.mkdir(mode=0o775)
        path.chmod(0o775)
    steps.phase("new")
    reply = steps.install(home_path, "ubuntu-install", "new", umask=CLI_UBUNTU_UMASK)
    need(cli_success(processes, "ubuntu-install", reply), "installer refused the default Ubuntu account layout; exit "
         + str(reply["exit"]) + cli_ci_stderr_detail(processes, manifest, "ubuntu-install", "installer"))
    steps.setup(home_path, "ubuntu-setup", "new", umask=CLI_UBUNTU_UMASK)
    steps.verify(home_path, "new", "ubuntu-version", fresh=True)
    steps.prepare(home_path, "ubuntu", "new")
    env = cli_environment(home_path)
    env["ELASTOS_CARRIER_MDNS"] = "0"
    opener = cli_path(home_path / CLI_DATA, CLI_OPENER)
    env["PATH"] = str(opener.parent) + ":" + env["PATH"]
    processes.roots[str(opener)] = {manifest["files"][manifest["consumer"]["files"][CLI_OPENER]]["sha256"]}
    cli_linux_home(processes, manifest, home_path, evidence, env, "ubuntu-home", CLI_UBUNTU_UMASK)
    # This Home's own state after prepare and Home close; the update must keep it. The lock
    # now names the gateway that just stopped, so only files and data are read here.
    before = cli_state(manifest, home_path, coordination=False)
    steps.phase(CLI_SYSTEM_PHASE)
    reply = steps.command(home_path, ["update"], "ubuntu-update", umask=CLI_UBUNTU_UMASK)
    need(cli_success(processes, "ubuntu-update", reply), "update failed on the default Ubuntu account layout; exit "
         + str(reply["exit"]) + cli_ci_stderr_detail(processes, manifest, "ubuntu-update", "update"))
    after = steps.verify(home_path, CLI_SYSTEM_PHASE, "ubuntu-updated-version", fresh=False)
    need(after["preserved"] == before["preserved"] and after["data"] == before["data"],
         "update changed preserved data on the default Ubuntu account layout")
    need(all(path.stat().st_mode & 0o777 == 0o775 for path in shared), "installation changed a shared folder's mode")
    evidence.update(status="passed", update={"from": manifest["new"]["version"], "to": manifest[CLI_SYSTEM_PHASE]["version"]})



# The person's contact is another person with a Home of their own on the published release. It has its own data folder
# and port, `elastos gateway` starts it, because the person's start has one port on a machine, and it is never updated.
CLI_CONTACT = "contact"
CLI_CONTACT_COMMANDS = tuple(CLI_CONTACT + end for end in ("-authority", "-bootstrap", "-network", "-first-start", "-home", "-person"))


def cli_free_port(kind):
    """The number stays this Home's own, also while it is stopped."""
    return runpy.run_path(str(Path(__file__).with_name("fixture_port.py")))["own_port"](kind)


def cli_fixed_carrier(home_path):
    """Give this Home a direct address that stays the same when it starts again, so that two Homes on one machine find
    each other. Settings before the first section belong to the whole file."""
    config = home_path / CLI_DATA / "config.toml"
    line = 'carrier_bind_addr = "127.0.0.1:' + str(cli_free_port(socket.SOCK_DGRAM)) + '"\n'
    line += "same_computer_pipe = false\n"  # they stand for two computers, before the update and after it
    config.write_text(line + (config.read_text() if config.exists() else ""))
    config.chmod(0o600)


def cli_join_contact(processes, home_path):
    """Before its first start: put a Home into the community of the contact's Home, as an operator does."""
    cli_fixed_carrier(home_path)
    network = home_path / CLI_DATA / "collaboration-network-v1.json"
    shutil.copyfile(processes.output / CLI_CONTACT / "network.json", network)
    network.chmod(0o600)


def cli_browser_settings(home_path):
    """The settings file that Browser's first opening makes when it is absent (ensure_viewer_ingress in setup/browser_config.rs).
    It is there before the first comparison, so that every later one asks for this file too."""
    path = home_path / CLI_DATA / "config/browser-viewer-ingress.json"
    path.write_text(json.dumps({"schema": "elastos.browser.viewer-ingress-config/v1", "listen_host": "127.0.0.1",
                                "advertised_host": "127.0.0.1", "port_start": 48100, "port_end": 48131}, indent=2, sort_keys=True))
    path.chmod(0o600)


def cli_contact(processes, manifest, home_path, steps):
    """The contact's Home and its person, who has an account when this returns. Answers how to end both."""
    home_path.mkdir(mode=0o700)
    processes.roots[str(home_path / ".local/bin/elastos")] = {manifest["files"][manifest["publications"]["old"]["binary"]]["sha256"]}
    need(cli_success(processes, "contact-install", steps.install(home_path, "contact-install", "old")), "the contact's installer failed")
    steps.setup(home_path, "contact-setup", "old")
    steps.verify(home_path, "old", "contact-version", fresh=True)
    steps.prepare(home_path, CLI_CONTACT, "old")
    folder, port = processes.output / CLI_CONTACT, cli_free_port(socket.SOCK_STREAM)
    folder.mkdir(mode=0o700)
    binary, env = str(home_path / ".local/bin/elastos"), {**cli_environment(home_path), "ELASTOS_CARRIER_MDNS": "0"}

    def command(label, *args):
        reply = processes.command([binary, "collaboration-config", *map(str, args)], env, home_path, label)
        need(reply["exit"] == 0, "the contact's Home could not make a community: " + label)

    def start(label):
        home = processes.spawn([binary, "gateway", "--addr", "127.0.0.1:" + str(port)], env, home_path, label)
        deadline = time.monotonic() + 90
        while home.poll() is None and time.monotonic() < deadline and not health(port):
            time.sleep(.2)
        need(home.poll() is None and health(port), "the contact's Home did not start")
        processes.observe_providers(home.pid)
        return home

    def stop(home):
        processes.observe_providers(home.pid)
        processes.signal_process(home.pid, signal.SIGTERM, group=True)
        need(home.wait(timeout=35) == 0, "the contact's Home did not stop cleanly")

    cli_fixed_carrier(home_path)
    first = start("contact-first-start")
    command("contact-authority", "create-authority-key", "--key", folder / "authority.key")
    command("contact-bootstrap", "export-local-bootstrap-receipt", "--data-root", home_path / CLI_DATA, "--runtime-kind", "gateway",
            "--output", folder / "bootstrap.json")
    command("contact-network", "generate-initial", "--authority-key", folder / "authority.key", "--network-id", "test.update",
            "--conversation-id", "community", "--bootstrap-peer", folder / "bootstrap.json", "--output", folder / "network.json")
    stop(first)
    network = home_path / CLI_DATA / "collaboration-network-v1.json"
    shutil.copyfile(folder / "network.json", network)
    network.chmod(0o600)
    home = start("contact-home")
    node = shutil.which("node")
    need(node is not None and "PLAYWRIGHT_BROWSERS_PATH" in os.environ, "the contact requires Node and Playwright")
    person = processes.spawn([node, str(Path(__file__).with_name("update-hop-contact.mjs")), "http://localhost:" + str(port), str(folder)],
                             {**cli_environment(home_path), **{name: os.environ[name] for name in ("PLAYWRIGHT_BROWSERS_PATH", "NODE_PATH")
                                                               if name in os.environ}}, home_path, "contact-person")
    deadline = time.monotonic() + 240
    while person.poll() is None and time.monotonic() < deadline and not (folder / "person.json").exists():
        time.sleep(.2)
    need((folder / "person.json").exists(), "the contact could not make an account" + cli_ci_stderr_detail(processes, manifest, "contact-person", "contact"))

    def end():
        (folder / "stop").touch()
        need(person.wait(timeout=60) == 0, "the contact's side of the journey failed")
        stop(home)

    return end


class CliOwnJourneyDone(Exception):
    """The journey of its own that cli_run was given has ended well."""


def cli_run(config, output, local_rehearsal=None, own=None):
    """`own` is another journey, which installs and starts its Homes with the steps of this one."""
    need(own is None or local_rehearsal is not None, "a journey of its own is a local rehearsal")
    manifest = cli_admit(config, local_rehearsal)
    root = Path(config["root"])
    need(output == cli_path(root, "results"), "CLI run requires its fresh root/results directory")
    output.mkdir(mode=0o700, exist_ok=False)
    processes = CliProcesses(output)
    result = {"schema": "elastos.update-hop.result/v1", "mode": CLI_MODE,
              "proof_kind": manifest["proof_kind"], "approval": manifest["approval"],
              "proof_scope": manifest.get("proof_scope", "production-positive"),
              "signer_did": manifest["signer_did"], "channel": manifest["channel"], "platform": manifest["platform"],
              "source": manifest["source"], "old": manifest["old"], "new": manifest["new"],
              "manifest_sha256": config["immutable"]["sha256"], "reference": manifest["reference"],
              "retrieval_reference": os.environ.get("ELASTOS_CI_FIXTURE_REFERENCE", ""),
              "started_at": datetime.datetime.now(datetime.timezone.utc).isoformat(), "paths": {}, "coordination": {}, "setup": {}}
    if manifest.get("build"):
        result["build"] = cli_json(cli_path(root, manifest["build"]))
    if "previous" in manifest:
        pin = cli_previous_pin()
        result["target_version"] = manifest["new"]["version"]
        result["candidate_support"] = cli_candidate_support(manifest)
        result["previous_release"] = {"version": pin["version"], "release_cid": pin["release_cid"], "release_sha256": pin["release_sha256"],
                                      "old_helpers": [name for name in CLI_PREVIOUS_ONLY if "bin/" + name in manifest["previous"]["support"]]}
    holder = output / "homes/holder"
    holder.mkdir(mode=0o700, parents=True)
    holder_data = holder / CLI_DATA
    holder_bin = holder / ".local/bin/elastos"
    # The old release installs with its own installer; this source's installer installs new.
    installers = {"old": cli_path(root, manifest.get("previous", manifest)["installer"]), "new": cli_path(root, manifest["installer"])}
    host, bootstrap, port, installer_bootstrap, carrier_port, published = None, None, None, None, None, None
    holder_config = holder_data / "config.toml"
    holder_labels, holder_config_text = [], None

    def command(home_path, args, label, evidence=None, umask=-1):
        reply = processes.command([str(home_path / ".local/bin/elastos"), *args],
                                  cli_environment(home_path), home_path, label, umask=umask)
        if evidence is not None:
            evidence.update(reply)
        if home_path != holder:
            result["coordination"][label] = cli_coordination(home_path)
        return reply

    def track(home_path, mapping):
        # Support executables change with the release, so each path admits every release's bytes.
        for relative, source_relative in mapping.items():
            if relative == ".local/bin/elastos" or relative.startswith(CLI_DATA + "/bin/"):
                binding = manifest["files"][source_relative]
                if binding["mode"] & 0o111:
                    processes.roots.setdefault(str(cli_path(home_path, relative)), set()).add(binding["sha256"])

    def phase(name):
        nonlocal host, bootstrap, port, published
        if name == published:
            return
        cli_inventory(root, manifest)
        need(digest(root / "manifest.json") == config["immutable"]["sha256"], "manifest changed during run")
        if host is not None:
            need(host.poll() is None, "holder exited before phase switch")
            processes.signal_process(host.pid, signal.SIGTERM, group=True)
            host.wait(timeout=10)
            need(lock_state(holder_data / "host-process.lock") != "held", "holder lock survives phase stop")
        if name is None:
            host = published = None
            return
        publication = manifest["publications"][name]
        snapshot = {CLI_PUBLISHER + "/release-head.json": publication["head"],
                    CLI_PUBLISHER + "/release.json": publication["release"],
                    CLI_PUBLISHER + "/publish-state.json": publication["receipt"],
                    CLI_PUBLISHER + "/artifacts/elastos-" + manifest["platform"]: publication["binary"],
                    CLI_PUBLISHER + "/artifacts/components-" + manifest["platform"] + ".json": publication["components"],
                    CLI_PUBLISHER + "/artifacts/model-catalog.json": publication["catalogue"]}
        support = cli_support_view(manifest, name)
        snapshot.update({CLI_PUBLISHER + "/artifacts/" + artifact: relative
                         for artifact, relative in support.get("setup", {}).get("artifacts", {}).items()})
        cli_copy(root, manifest, snapshot, holder_data)
        label = "holder-" + str(len(processes.processes))
        holder_labels.append(label)
        host = processes.spawn([str(holder_bin), "gateway", "--addr", "127.0.0.1:" + str(port),
                                "--cache-dir", str(holder / "gateway-cache")], cli_environment(holder), holder, label)
        deadline = time.monotonic() + 40
        while host.poll() is None and time.monotonic() < deadline:
            if health(port) and lock_state(holder_data / "host-process.lock") == "held":
                break
            time.sleep(0.2)
        need(host.poll() is None and health(port), "holder failed phase readiness")
        processes.observe_providers(host.pid)
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(f"http://127.0.0.1:{port}/.well-known/elastos/carrier-bootstrap.json?role=publisher", timeout=5) as response:
            current = json.load(response)
        cli_holder_bootstrap(current, holder_node_id)
        if bootstrap is not None:
            need(current["node_id"] == bootstrap["node_id"], "holder node changed between phases")
        bootstrap = current
        installer_bootstrap.publication, published = publication, name

    def install(home_path, label, release, umask=-1, *, with_setup=False):
        if with_setup:
            view = cli_support_view(manifest, release)
            track(home_path, {CLI_DATA + "/" + target: relative for target, relative in cli_setup_files(view).items()})
        env = cli_environment(home_path)
        env.update(ELASTOS_PUBLISHER_GATEWAY=installer_bootstrap.url,
                   ELASTOS_SOURCE_CONNECT_TICKET=bootstrap["ticket"], ELASTOS_PUBLISHER_NODE_ID=bootstrap["node_id"])
        installer_bootstrap.enabled = True
        try:
            args = [] if with_setup else ["--install-only"]
            reply = processes.command(["/bin/bash", str(installers[release]), *args], env, home_path, label,
                                      timeout=180, umask=umask)
            result["coordination"][label] = cli_coordination(home_path, required=reply["exit"] == 0)
            return reply
        finally:
            installer_bootstrap.enabled = False

    def setup(home_path, label, release, umask=-1, *, extra=()):
        view = cli_support_view(manifest, release)
        track(home_path, {CLI_DATA + "/" + target: relative for target, relative in cli_setup_files(view).items()})
        evidence = {"status": "failed", "release": release}
        result["setup"][label] = evidence
        reply = command(home_path, ["setup", *extra], label, evidence, umask)
        need(cli_success(processes, label, reply), "installed setup failed; command exit " + str(reply["exit"])
             + cli_ci_stderr_detail(processes, manifest, label, label))
        for filename, key in (("components.json", "components"), ("model-catalog.json", "catalogue")):
            need(digest(home_path / CLI_DATA / filename) == manifest["files"][manifest["publications"][release][key]]["sha256"],
                 "installed setup " + key + " hash differs")
        cli_verify_setup_support(root, view, home_path)
        evidence["status"] = "passed"

    def prepare(home_path, label, release):
        view = cli_support_view(manifest, release)
        cli_verify_setup_support(root, view, home_path)
        setup_targets = cli_setup_files(view) if "setup" in view else {}
        mapping = {target: relative for target, relative in view["consumer"]["files"].items()
                   if target not in setup_targets}
        cli_copy(root, manifest, mapping, home_path / CLI_DATA)
        track(home_path, {CLI_DATA + "/" + target: relative for target, relative in view["consumer"]["files"].items()})
        need(command(home_path, ["node", "info", "--json"], label + "-identity")["exit"] == 0, "consumer fixture identity failed")
        for group, values in cli_state(manifest, home_path)["preserved"].items():
            need(all(value for value in values.values()), group + " preservation fixture absent")

    def verify(home_path, publication_name, label, fresh):
        """fresh: written by an installer, which caches no head; else by an update."""
        cli_tidied(home_path)
        observation = cli_state(manifest, home_path)
        publication = manifest["publications"][publication_name]
        for key in ("binary", "components", "catalogue"):
            need(observation[key] == manifest["files"][publication[key]]["sha256"], "installed " + key + " hash differs")
        version = manifest[publication_name]["version"]
        reply = command(home_path, ["--version"], label)
        need(reply["exit"] == 0 and processes.text(label) == "elastos " + version + "\n"
             and not processes.text(label, "stderr"), "installed exact version differs")
        stored = observation["sources"]["sources"][0]
        need(stored["publisher_dids"] == [manifest["signer_did"]] and stored["channel"] == manifest["channel"]
             and stored["publisher_node_id"] == bootstrap["node_id"] and stored["connect_ticket"]
             and stored["gateways"] == [installer_bootstrap.url]
             and stored["install_path"] == str(cli_runtime(home_path))
             and stored["installed_version"] == version, "installed trust/config binding differs")
        expected = cli_expected_installed_metadata(manifest, publication_name)
        if fresh:
            need(not stored["head_cid"], "frozen installer cached a head CID")
            need(observation["installed_metadata"] in (None, expected), "installed metadata differs")
            if observation["installed_metadata"] is None:
                need(cli_legacy_installed_metadata(home_path) == expected, "legacy installed metadata hash differs")
        else:
            need(observation["installed_metadata"] == expected, "installed consumed metadata hash differs")
            need(stored["head_cid"] == manifest["files"][publication["head"]]["cid"],
                 "installed consumed head CID differs")
        return observation

    def ubuntu_layout():
        """The Ubuntu account case (cli_ubuntu_layout) on its own Home."""
        home_path = output / "homes/ubuntu-umask"
        home_path.mkdir(mode=0o750)
        shared = [home_path / folder for folder in (".local", ".local/bin", ".local/share")]
        evidence = {"status": "failed", "umask": "002", "group_writable": [str(path.relative_to(home_path)) for path in shared]}
        result["paths"]["m2-discovery"]["checks"][CLI_UBUNTU_CASE] = evidence
        processes.roots[str(home_path / ".local/bin/elastos")] = {
            manifest["files"][manifest["publications"][name]["binary"]]["sha256"] for name in ("new", CLI_SYSTEM_PHASE)}
        cli_ubuntu_layout(processes, manifest, home_path, evidence,
                          SimpleNamespace(phase=phase, install=install, setup=setup, verify=verify, prepare=prepare, command=command))

    failed_homes = []
    try:
        holder_mapping = manifest["holder"]["files"]
        binaries = {target: relative for target, relative in holder_mapping.items() if "/ipfs-repo/" not in target}
        cli_copy(root, manifest, binaries, holder)
        need(not holder_config.exists(), "holder fixture must leave transport configuration to the observer")
        own_port = runpy.run_path(str(Path(__file__).with_name("fixture_port.py")))["own_port"]
        carrier_port = own_port(socket.SOCK_DGRAM)
        holder_config_text = ('carrier_bind_addr = "127.0.0.1:' + str(carrier_port) + '"\n'
                              'gateway_public_publisher_bootstrap = true\n'
                              'same_computer_pipe = false\n')  # the holder stands for another computer
        holder_config.write_text(holder_config_text)
        holder_config.chmod(0o600)
        track(holder, manifest["holder"]["files"])
        kubo_env = cli_environment(holder)
        kubo_env["IPFS_PATH"] = str(holder_data / "ipfs-repo")
        need(processes.command([str(holder_data / "bin/kubo"), "init", "--profile=test"], kubo_env, holder, "holder-kubo-init")["exit"] == 0,
             "disposable Kubo fixture initialization failed")
        cli_copy(root, manifest, {target: relative for target, relative in holder_mapping.items() if target not in binaries}, holder)
        identity = command(holder, ["node", "info", "--json"], "holder-identity")
        need(identity["exit"] == 0, "disposable holder identity failed")
        holder_did = cli_json(output / "holder-identity.stdout")["did"]
        holder_node_id = cli_holder_node_id(holder_did)
        need(holder_did != manifest["signer_did"], "holder and signer identities coincide")
        port = own_port()
        installer_bootstrap = CliBootstrap(root, manifest)
        cli_install_holder_signed_release(holder, root, manifest)
        phase("old")
        if own is not None:
            result["own"] = own(SimpleNamespace(root=root, manifest=manifest, output=output, processes=processes, phase=phase,
                                                install=install, setup=setup, prepare=prepare, verify=verify, command=command,
                                                track=track, content=installer_bootstrap.content))
            result["content_lookups"] = installer_bootstrap.content_lookups
            phase(None)
            raise CliOwnJourneyDone
        consumer = output / "homes/cli"
        consumer.mkdir(mode=0o700)
        main_bin = str(consumer / ".local/bin/elastos")
        processes.roots[main_bin] = {manifest["files"][publication["binary"]]["sha256"] for publication in manifest["publications"].values()}
        result["paths"]["m1-install"] = {"status": "failed", "checks": {}}
        reply = install(consumer, "m1-install", "old")
        need(cli_success(processes, "m1-install", reply), "fresh installer failed")
        setup(consumer, "m1-setup", "old")
        verify(consumer, "old", "m1-version", fresh=True)
        result["paths"]["m1-install"]["checks"]["positive"] = {"status": "passed", **reply}
        prepare(consumer, "main", "old")
        before = cli_state(manifest, consumer)
        if "initial_home" in manifest:
            real = "previous" in manifest and manifest["proof_kind"] == "real-runtime"
            if real:
                end_contact = cli_contact(processes, manifest, output / "homes" / CLI_CONTACT,
                                          SimpleNamespace(install=install, setup=setup, verify=verify, prepare=prepare))
                offline = output / "homes/cli-crash"
                offline.mkdir(mode=0o700)
                processes.roots[str(offline / ".local/bin/elastos")] = processes.roots[main_bin].copy()
                need(cli_success(processes, "crash-install", install(offline, "crash-install", "old")), "crash install failed")
                setup(offline, "crash-setup", "old")
                verify(offline, "old", "crash-version", fresh=True)
                prepare(offline, "crash", "old")
                cli_join_contact(processes, offline)
                cli_browser_settings(offline)
                cli_proof = cli_initial_home(processes, manifest, offline, {}, phase, root,
                                             recover=cli_crash_rollback_journey, cli_only=True)
                result["crash_rollback"] = cli_proof["crash_rollback"]
                result["crash_rollback"]["cli"]["clean_teardown"] = cli_proof["cleanup"]["reaped"]
                phase("old")
            initial = output / "homes/initial-home"
            initial.mkdir(mode=0o700)
            processes.roots[str(initial / ".local/bin/elastos")] = {manifest["files"][manifest["publications"]["old"]["binary"]]["sha256"]}
            need(cli_success(processes, "initial-home-install", install(initial, "initial-home-install", "old")), "initial Home installer failed")
            setup(initial, "initial-home-setup", "old")
            verify(initial, "old", "initial-home-version", fresh=True)
            prepare(initial, "initial-home", "old")
            if real:
                cli_join_contact(processes, initial)
                cli_browser_settings(initial)
            # The updates refresh support while Home runs its providers; cleanup admits both releases' bytes.
            track(initial, {CLI_DATA + "/" + target: relative for target, relative in cli_setup_files(cli_support_view(manifest, "new")).items()})
            result["paths"]["m1-install"]["checks"]["initial-home"] = {
                "status": "failed", "proof_scope": "installed-initial-home", "support_scope": "frozen-source-home"}
            result["paths"]["m1-install"]["checks"]["initial-home"] = cli_initial_home(
                processes, manifest, initial, result["paths"]["m1-install"]["checks"]["initial-home"], phase, root,
                recover=cli_crash_rollback_journey)
            if real:
                end_contact()
                if cli_engine_recovery_needed(manifest["platform"], manifest["old"]["version"]):
                    result["paths"]["m1-install"]["checks"]["engine-recovery"] = cli_engine_recovery(
                        processes, root, manifest, output / "homes/engine", SimpleNamespace(phase=phase, install=install, setup=setup))
            if "crash_rollback" in result:
                home = result["paths"]["m1-install"]["checks"]["initial-home"]
                crash = result["crash_rollback"]
                crash.update(home.pop("crash_rollback"))
                crash["cutover"] = {"version": home["system"]["published_system"]["to"],
                                    "user_data_preserved": home["user_data_zero_loss"]["localhost_file_sha256_matches"],
                                    "clean_teardown": home["cleanup"]["reaped"]}
                for field in ("snapshot_sha256_matches", "user_data_preserved"):
                    crash[field] = all(row[field] for case, row in crash.items() if case in CLI_CRASH_CASES)
        result["paths"]["m2-discovery"] = {"status": "failed", "checks": {}}
        if result["proof_scope"] in ("production-positive", "ci-rehearsal", "local-rehearsal"):
            phase("new")
            result["paths"]["m2-discovery"] = {"status": "failed", "checks": {}}
            reply = command(consumer, ["update", "--check"], "m2-check")
            need(cli_success(processes, "m2-check", reply) and cli_asked_the_source(processes.text("m2-check"))
                 and cli_state(manifest, consumer) == before, "plain Carrier check failed or changed files")
            result["paths"]["m2-discovery"]["checks"]["check"] = {"status": "passed", **reply}
            apply = {"status": "failed"}
            result["paths"]["m2-discovery"]["checks"]["apply"] = apply
            reply = command(consumer, ["update"], "m2-apply", apply)
            if not (cli_success(processes, "m2-apply", reply) and cli_asked_the_source(processes.text("m2-apply"))):
                raise ValueError("plain Carrier apply failed; command exit " + str(reply["exit"])
                                 + cli_ci_stderr_detail(processes, manifest, "m2-apply", "m2-apply"))
            need(result["coordination"]["m2-apply"]["pid"] == reply["pid"], "apply coordination PID differs from its owned command")
            after = verify(consumer, "new", "m2-version", fresh=False)
            need(after["coordination"] == result["coordination"]["m2-apply"], "version command changed Runtime coordination metadata")
            cli_verify_setup_support(root, cli_support_view(manifest, "new"), consumer)
            expected_sources = json.loads(json.dumps(before["sources"]))
            expected_sources["sources"][0].update(installed_version=manifest["new"]["version"], head_cid=manifest["files"][manifest["publications"]["new"]["head"]]["cid"])
            changed = list(cli_changed({**{key: before[key] for key in ("preserved", "data")}, "sources": expected_sources},
                                       {key: after[key] for key in ("preserved", "data", "sources")}))
            need(not changed, "config/data/support preservation differs: " + ", ".join(changed[:9]))
            # `elastos update` of the release before only adds and replaces: a program that the new release does not know stays on
            # the disk, on no list, and nothing starts it. That updater is published, so the result says it and does not hide it.
            apply["old_helpers_left"] = cli_old_helpers(consumer)
            apply["status"] = "passed"
            custody_before = files(consumer / CLI_DATA)
            custody = cli_repeat_custody(root, manifest, consumer)
            reply = command(consumer, ["update"], "m2-repeat")
            need(cli_success(processes, "m2-repeat", reply) and "Installed release is up to date." in processes.text("m2-repeat"),
                 "first repeat update failed")
            additions = cli_verify_repeat_custody(custody_before, files(consumer / CLI_DATA), custody)
            repeated = cli_state(manifest, consumer)
            need(repeated["binary"] == after["binary"], "first repeat changed the installed Runtime")
            result["paths"]["m2-discovery"]["checks"]["repeat"] = {"status": "passed", "custody_additions": additions, **reply}
            reply = command(consumer, ["update"], "m2-repeat-noop")
            need(cli_success(processes, "m2-repeat-noop", reply) and "Installed release is up to date." in processes.text("m2-repeat-noop")
                 and cli_state(manifest, consumer) == repeated, "second repeat update changed the installed fixture")
            cli_repeat_did_not_fetch(processes.text("m2-repeat-noop") + processes.text("m2-repeat-noop", "stderr"))
            need(files(consumer / CLI_DATA) == custody_before | {path: custody[path] for path in additions},
                 "second repeat changed installed support or user data")
            result["paths"]["m2-discovery"]["checks"]["repeat-noop"] = {"status": "passed", **reply}
            if manifest["platform"].endswith("-linux") and "initial_home" in manifest and CLI_SYSTEM_PHASE in manifest["publications"]:
                ubuntu_layout()
        refusals = manifest["selectors"]["m1-install"]["refusals"]
        for case in [*refusals, CLI_INSTALLER_CASE] if refusals else []:
            # A fresh install of a newer component kind is the installer's job, not a refusal.
            if case != CLI_INSTALLER_CASE:
                phase(case)
                fresh = output / ("homes/m1-" + case)
                fresh.mkdir(mode=0o700)
                label = "m1-" + case
                reply = install(fresh, label, "new")
                unchanged = not files(fresh / ".local") and not files(fresh / CLI_DATA)
                refusal = cli_refusal(case, reply, processes.text(label), processes.text(label, "stderr"), unchanged)
                result["paths"]["m1-install"]["checks"][case] = refusal
                need(refusal["status"] == "passed", "fresh installer refusal boundary differs")
            # Refusals are offered to this source's Runtime: the seed installs new, and every
            # refusal publication is labelled with the release after it.
            phase("new")
            target = output / ("homes/m2-" + case)
            target.mkdir(mode=0o700)
            processes.roots[str(target / ".local/bin/elastos")] = {manifest["files"][manifest["publications"]["new"]["binary"]]["sha256"]}
            need(cli_success(processes, "seed-" + case, install(target, "seed-" + case, "new")), "refusal consumer installation failed")
            setup(target, "seed-setup-" + case, "new")
            verify(target, "new", "seed-version-" + case, fresh=True)
            prepare(target, "seed-" + case, "new")
            if case == CLI_INSTALLER_CASE:
                cli_install_gateway(target, True)
            original = cli_refusal_state(manifest, case, target)
            phase(case)
            if case.startswith("wrong-signer-"):
                check_label = "m2-check-" + case
                check_reply = command(target, ["update", "--check"], check_label)
                check_refusal = cli_refusal(case, check_reply, processes.text(check_label), processes.text(check_label, "stderr"), cli_state(manifest, target) == original)
                result["paths"]["m2-discovery"]["checks"][case + "-check"] = check_refusal
                need(check_refusal["status"] == "passed", "Carrier check refusal boundary differs")
            label = "m2-" + case
            reply = command(target, ["update"], label)
            cli_tidied(target)
            refusal = cli_refusal(case, reply, processes.text(label), processes.text(label, "stderr"), cli_refusal_state(manifest, case, target) == original)
            result["paths"]["m2-discovery"]["checks"][case] = refusal
            need(refusal["status"] == "passed", "plain update refusal boundary differs")
        # The last holder stops as the ones before it. The cleanup signals its helpers too, and Home then says that one of
        # them did not end in order.
        phase(None)
        for entry in result["paths"].values():
            entry["status"] = "passed"
    except CliOwnJourneyDone:
        pass
    except (OSError, ValueError, TypeError, KeyError, StopIteration, subprocess.SubprocessError, KeyboardInterrupt) as error:
        result["failure"] = cli_safe_error(error, processes)
        failed_homes = sorted(path for path in (output / "homes").iterdir() if path.is_dir()) if (output / "homes").is_dir() else []
        result["diagnostics"] = cli_failure_diagnostics(processes, manifest, failed_homes, "after-failure")
    finally:
        result["cleanup"] = processes.cleanup(failed_homes=failed_homes)
        try:
            if installer_bootstrap is not None:
                installer_bootstrap.close()
                result["transport"] = {"m2_http_fallback_requests": installer_bootstrap.fallback_requests,
                                       "installer_bootstrap_closed": True, "bootstrap_errors": installer_bootstrap.errors}
                need(installer_bootstrap.fallback_requests == 0, "update attempted an HTTP fallback")
                need(installer_bootstrap.errors == 0, "installer bootstrap request failed")
            result["holder_output"] = [{"label": label, "clean": cli_clean_output(processes, label),
                                        "stdout_sha256": digest(output / (label + ".stdout")),
                                        "stderr_sha256": digest(output / (label + ".stderr"))} for label in holder_labels]
            need(all(entry["clean"] for entry in result["holder_output"]), "holder output contains an endpoint error")
            cli_inventory(root, manifest)
            need(digest(root / "manifest.json") == config["immutable"]["sha256"], "manifest changed during run")
            if local_rehearsal is not None:
                need(cli_local_rehearsal(local_rehearsal) == manifest["source"], "local hop source changed during run")
            need(lock_state(holder_data / "host-process.lock") != "held" and (port is None or not health(port)), "holder remains active after cleanup")
            if carrier_port is not None:
                need(holder_config.read_text() == holder_config_text and holder_config.stat().st_mode & 0o777 == 0o600,
                     "holder transport configuration changed")
        except (OSError, ValueError, KeyError) as error:
            result["cleanup"]["errors"].append(cli_safe_error(error))
        result["cleanup"]["passed"] = not result["cleanup"]["errors"]
        whole = "own" in result if own is not None else len(result["paths"]) == 2
        result["status"] = "passed" if "failure" not in result and result["cleanup"]["passed"] and whole and all(entry["status"] == "passed" for entry in result["paths"].values()) else "failed"
        write(output / "result.json", result)
    print(str(output / "result.json"))
    return run_exit(result, result["status"] == "passed")


def cli_staged_inventory_file(path, inventory):
    """Match the same candidate file names used by cli_interrupt_update."""
    if type(path) is not str or not isinstance(inventory, list) or path not in inventory:
        return False
    if any(part in ("", ".", "..") for part in path.split("/")):
        return False
    for entry in CLI_RELEASE_SUPPORT:
        if entry.endswith("/"):
            if path.startswith(entry) and len(path) > len(entry):
                return True
        elif path == entry:
            return True
    return False


class CliRule(typing.NamedTuple):
    """A leaf that differs between good runs: its name, and the test it must pass."""
    name: str
    test: typing.Callable


class CliEach(typing.NamedTuple):
    """A list with at least `least` rows, each matching `row`."""
    row: object
    least: int = 1


def cli_rule(name, test, kind=str):
    # bool is an int in Python; a leaf keeps its own kind.
    return CliRule(name, lambda value: type(value) is kind and bool(test(value)))


def cli_pattern(name, pattern):
    return cli_rule(name, lambda value: re.fullmatch(pattern, value))


CLI_SHA256 = cli_pattern("a SHA-256", "[0-9a-f]{64}")
CLI_GENERATION = cli_pattern("a generation", "[0-9a-f]{32}")
CLI_CID = cli_pattern("a content id", "baf[a-z2-7]{4,}")
CLI_TEXT = cli_rule("some text", lambda value: value.strip())
CLI_PID = cli_rule("a process number", lambda value: 0 < value <= 0x7fffffff, int)
CLI_COUNT = cli_rule("a duration", lambda value: value >= 0, int)
CLI_FORMER = cli_rule("a list of old helpers", lambda value: value in ([], list(CLI_PREVIOUS_ONLY)), list)
CLI_PATH = cli_rule("a relative path", lambda value: re.fullmatch(r"[A-Za-z0-9._@+/-]+", value)
                    and not any(part in ("", ".", "..") for part in value.split("/")))


def cli_differences(value, wanted, path="result"):
    """Every place where `value` is not the described good result."""
    if isinstance(wanted, CliRule):
        try:
            matches = wanted.test(value)
        except (AttributeError, IndexError, KeyError, TypeError, ValueError):
            matches = False
        if not matches:
            yield path + " is not " + wanted.name
    elif isinstance(wanted, CliEach):
        if type(value) is not list or len(value) < wanted.least:
            yield path + " is not a list of at least " + str(wanted.least)
        else:
            for index, row in enumerate(value):
                yield from cli_differences(row, wanted.row, f"{path}[{index}]")
    elif type(wanted) is dict:
        if type(value) is not dict:
            yield path + " is not a record"
            return
        for key in sorted(set(value) ^ set(wanted), key=str):
            yield path + "." + str(key) + (" is unknown" if key in value else " is missing")
        for key in wanted:
            if key in value:
                yield from cli_differences(value[key], wanted[key], path + "." + str(key))
    elif type(wanted) is list:
        if type(value) is not list or len(value) != len(wanted):
            yield path + " is not a list of " + str(len(wanted))
        else:
            for index, (row, good) in enumerate(zip(value, wanted)):
                yield from cli_differences(row, good, f"{path}[{index}]")
    elif type(value) is not type(wanted) or value != wanted:
        yield path + " is not " + json.dumps(wanted)


CLI_HOME_RECORD = "paths.m1-install.checks.initial-home"


def cli_at(result, path):
    """The value at a dotted path. `@label` picks the row of a command, `~` is the initial Home."""
    value = result
    for key in path.replace("~", CLI_HOME_RECORD).split("."):
        value = next(row for row in value if row["label"] == key[1:]) if key.startswith("@") else value[key]
    return value


def cli_ties(result):
    """Which fields of one run must be equal, and which must differ. Every row is a name and its
    fields; the description below says only what each field may look like by itself."""
    linux, seeds = result["platform"].endswith("-linux"), (*CLI_REFUSALS, CLI_INSTALLER_CASE)
    own = "cleanup.owned_processes.@"
    replies = {**{"setup." + label: label for label in result["setup"]}, "paths.m1-install.checks.positive": "m1-install",
               **{"paths.m1-install.checks." + case: "m1-" + case for case in CLI_REFUSALS},
               **{"paths.m2-discovery.checks." + case: "m2-" + case for case in ("check", "apply", "repeat", "repeat-noop", *seeds)},
               **{"paths.m2-discovery.checks." + case + "-check": "m2-check-" + case for case in ("wrong-signer-head", "wrong-signer-release")},
               "~.undo.refused_plain_update": "undo-plain-update", "~.undo.rollback": "undo-rollback",
               "~.undo.refused_closed_home": "undo-closed-home",
               "~.undo.refused_pre_records": "undo-pre-records", "~.undo.refused_unsigned_rollback": "undo-unsigned-rollback"}
    # The lock of a Home names the installer's own child until an update of that Home takes it.
    installed = {"m1": ("m1-install", "m1-setup", "m1-version", "main-identity", "m2-check"),
                 **{home: (home + "-install", home + "-setup", home + "-version", home + "-identity") for home in (CLI_CONTACT, "crash", "initial-home")},
                 **{case: ("seed-" + case, "seed-setup-" + case, "seed-version-" + case, "seed-" + case + "-identity", "m2-" + case,
                           *(("m2-check-" + case,) if case.startswith("wrong-signer-") else ())) for case in seeds},
                 **({"ubuntu": ("ubuntu-install", "ubuntu-setup", "ubuntu-version", "ubuntu-identity")} if linux else {})}
    updated = {"m2-apply": ("m2-apply", "m2-version", "m2-repeat", "m2-repeat-noop"),
               **({"ubuntu-update": ("ubuntu-update", "ubuntu-updated-version")} if linux else {})}
    if cli_engine_recovery_needed(result["platform"], result["old"]["version"]):
        installed["engine"] = ("engine-install", "engine-setup")
        replies["paths.m1-install.checks.engine-recovery"] = "engine-recovery"

    def locks(labels):
        return ["coordination." + label + ".pid" for label in labels]
    before, after = "~.user_data_zero_loss.before.revision", "~.system.stages.post-update-item.revision"
    hosts = ("~.host", "~.system.published_system.host", "~.system.host")
    equal = [
        ("the tested source", ["source", "new.source", "build.source", "build.new.source", "build." + CLI_SYSTEM_PHASE + ".source",
                               *(["build.intermediates.source"] if "intermediates" in result["build"] else []),
                               *(["build." + CLI_NEVER_READY + ".source"] if CLI_NEVER_READY in result["build"] else [])]),
        ("the source of the pinned release", ["old.source", "build.old.source"]),
        ("the program of the pinned release", ["build.old.sha256", "old.binary_sha256", "~.controller_sha256"]),
        ("the program of the new release", ["build.new.sha256", "new.binary_sha256", "~.undo.readiness.controller_sha256"]),
        ("the preference before the update", [before, *("~.user_data_zero_loss." + name + ".revision" for name in ("rollback", "cutover", "next"))]),
        ("the wallet account", ["~.user_data_zero_loss." + name + ".wallet_account_sha256"
                                for name in ("before", "rollback", "cutover", "next", "undo")]),
        ("the person's messages", ["~.user_data_zero_loss." + name + ".messages_sha256"
                                   for name in ("before", "rollback", "cutover", "next", "undo")]),
        ("the person's contact", ["~.user_data_zero_loss." + name + ".contact_sha256"
                                  for name in ("before", "rollback", "cutover", "next", "undo")]),
        *((what, ["~.user_data_zero_loss." + name + "." + key for name in ("before", "rollback", "cutover", "next", "undo")])
          for key, what in CLI_MADE.items()),
        ("the old helpers that a terminal update leaves", ["previous_release.old_helpers", "paths.m2-discovery.checks.apply.old_helpers_left"]),
        ("the pinned release that Undo was given", ["~.undo.refused_pre_records.head_cid", "~.undo.refused_closed_home.head_cid"]),
        ("the preference after the update", [after, "~.undo.account.written.revision", "~.undo.account.after_undo.revision",
                                             "~.user_data_zero_loss.undo.revision"]),
        ("the System Home before and after each crash", ["crash_rollback." + name + "." + key for name in ("staging", "automatic", "cold")
                                                         for key in ("snapshot_sha256", "restored_sha256")]),
        ("the CLI Home before and after its crash", ["crash_rollback.cli.snapshot_sha256", "crash_rollback.cli.restored_sha256"]),
        *(("the process of " + label, [record + ".pid", own + label + ".pid"]) for record, label in replies.items()),
        ("the first controller", ["~.controller.pid", "~.controller.group", "~.host.parent", own + "initial-home-start.pid"]),
        # The fresh start brings the updater of the installed release, and that one does the next update.
        ("the published release's updater", ["~.system.published_system.host.parent", own + "cold-restored.pid"]),
        ("the updater after the fresh start", ["~.system.host.parent", own + "fresh-home-start.pid"]),
        *(("the group of " + host, [host + ".pid", host + ".group"]) for host in hosts),
        *(("the lock of the installed " + home, locks(labels)) for home, labels in installed.items()),
        *(("the lock of " + label, [own + label + ".pid", *locks(labels)]) for label, labels in updated.items())]
    if "reference" in result["build"]:
        equal.append(("the reference of a local run", ["reference", "build.reference"]))
    home_locks = locks(labels[0] for labels in (*installed.values(), *updated.values()))
    if "engine" in installed:
        home_locks.append("coordination.engine-recovery.pid")
    different = [
        ("the programs of the releases", ["build.old.sha256", "build.new.sha256", "build." + CLI_SYSTEM_PHASE + ".sha256",
                                          *(["build." + CLI_NEVER_READY + ".sha256"] if CLI_NEVER_READY in result["build"] else [])]),
        ("the two sources", ["source", "old.source"]),
        ("the releases that Undo was given", ["~.undo.head_cid", "~.undo.refused_pre_records.head_cid", "~.undo.refused_unsigned_rollback.head_cid"]),
        ("the processes of Home", ["~.controller.pid", own + "cold-restored.pid", own + "fresh-home-start.pid", *(host + ".pid" for host in hosts)]),
        ("the start times of Home", ["~.controller.start", *(host + ".start" for host in hosts)]),
        ("the starts of Home", ["~.generation", "~.undo.readiness.generation",
                                *(["paths.m2-discovery.checks." + CLI_UBUNTU_CASE + ".home.generation"] if linux else []),
                                *(["paths.m1-install.checks.engine-recovery.home.generation"] if "engine" in installed else [])]),
        ("the two preferences", [before, after]),
        ("the locks of the Homes", home_locks)]
    if "engine" in installed:
        different.append(("the two engines", ["paths.m1-install.checks.engine-recovery." + side for side in ("before", "after")]))
    return equal, different


def cli_broken_ties(result):
    equal, different = cli_ties(result)
    for name, paths in equal:
        values = [cli_at(result, path) for path in paths]
        if any(value != values[0] for value in values):
            yield name + " differs between " + ", ".join(paths)
    for name, paths in different:
        values = [cli_at(result, path) for path in paths]
        if any(value in values[:index] for index, value in enumerate(values)):
            yield name + " are not all different: " + ", ".join(paths)


def cli_good_result(result, target, next_version):
    """One closed description of a good result: every leaf is a fixed value or a named rule.
    cli_differences refuses anything missing, unknown or different, so a record that a run
    starts to write must be described here first. It covers what real Linux runs on both
    processors, a Mac run and a local rehearsal write."""
    pin, build, linux = cli_previous_pin(), result["build"], result["platform"].endswith("-linux")
    home = result["paths"]["m1-install"]["checks"]["initial-home"]
    old, local = pin["version"], result["proof_scope"] == "local-rehearsal"
    never_ready = CLI_NEVER_READY in build
    source = {"commit": cli_pattern("a commit", "[0-9a-f]{40}"), "tree": cli_pattern("a tree", "[0-9a-f]{40}")}

    def program(version, **fields):
        return {"version": version, "sha256": CLI_SHA256, "source": source, **fields}

    # Every command by its label. A refusal ends with 1; the journey kills three on purpose.
    crash = result["crash_rollback"]
    refused = {*("m1-" + case for case in CLI_REFUSALS), *("m2-" + case for case in (*CLI_REFUSALS, CLI_INSTALLER_CASE)),
               "m2-check-wrong-signer-head", "m2-check-wrong-signer-release", "undo-plain-update", "undo-closed-home", "undo-pre-records",
               "undo-unsigned-rollback", "v3-bundle-untrusted", "v3-bundle-changed"}
    ends = {**dict.fromkeys(refused, 1), "rollback-home-start": -9, "staging-restored": -9, "cli-interrupt": -9}
    owned = {row["label"]: row for row in result["cleanup"]["owned_processes"]}

    def reply(label, **fields):
        return {"exit": ends.get(label, 0), "timed_out": False, "pid": CLI_PID, "elapsed_ms": CLI_COUNT,
                "stdout_sha256": CLI_SHA256, "stderr_sha256": CLI_SHA256, **fields}

    def cleanup(labels):
        def ended(row):
            return type(row) is dict and set(row) == {"label", "pid", "exit"} and type(row["exit"]) is int \
                and row["exit"] == ends.get(row["label"], 0)
        rows = cli_rule("every command once, each with its expected exit", lambda rows: all(ended(row) and CLI_PID.test(row["pid"])
                        and CLI_TEXT.test(row["label"]) for row in rows) and len({row["label"] for row in rows}) == len(rows)
                        and labels({row["label"] for row in rows}), list)
        return {"passed": True, "errors": [], "remaining_pids": [], "owned_processes": rows,
                "ended": CliEach({"pid": CLI_PID, "reason": cli_rule("a known reason", lambda value: value in (
                    "gone, zombie or not owned", "process identity changed"))}, 0)}

    process = {"pid": CLI_PID, "group": CLI_PID, "parent": CLI_PID,
               "start": cli_pattern("a kernel start time", r"linux:[0-9a-f-]{36}:[0-9]+" if linux else r"macos:[0-9]+:[0-9]+")}

    def stage(current, offer=None, changes="", status=CLI_TEXT, same_window=False):
        return {"shown": True, "frame": True, "offer": offer is not None, "can_apply": offer is not None, "changes": changes,
                "current_version": current, "installed_version": current, "new_version": offer or "", "same_window": same_window,
                "status": status}

    def updated(name, version):
        # A reloaded System asks for a reload of Home. A new window may only say that Home is up to date.
        reload = f"Updated to {version}. Reload Home to finish."
        return stage(version, status=cli_rule("an update to " + version, lambda value: value in (reload, "Home is up to date.")),
                     same_window=cli_rule("a new window, or one that asks for a reload", lambda value: not value
                                          or system["stages"][name]["status"] == reload, bool))

    def gave_up(version):
        # The updater waited out the whole time a start may take, and System offers the release again.
        return {"from": next_version, "to": version, "authenticated_health": True, "preserved": True, "elapsed_ms": cli_rule(
                    "the time a start may take, then the start of the release before", lambda value: 110_000 <= value <= 300_000, int),
                "system": stage(version, next_version, "Fixture " + CLI_NEVER_READY, cli_never_ready_status(version),
                                cli_rule("the window that stayed open, or a new one", lambda value: True, bool))}

    install = cli_rule("the install command", lambda value: value.endswith(CLI_INSTALL_COMMAND) and "not valid" not in value)
    system = home["system"]
    revision = cli_rule("a saved revision", lambda value: value > 0, int)
    data = {name: {**dict.fromkeys(("same_passkey", "same_principal", "recovery_binding_matches", "root_encrypted", "guests_allowed", "sentinels_match", *CLI_APP_ANSWERS, "linked_wallet_signs_in"), True),
                   **dict.fromkeys(CLI_MADE, CLI_SHA256),
                   "localhost_file_sha256": CLI_DOCUMENT_SHA256, "wallet_account_sha256": CLI_SHA256, "messages_sha256": CLI_SHA256, "contact_sha256": CLI_SHA256, "theme": "light" if name == "undo" else "auto", "revision": revision,
                   "browser_offered": cli_component_platform(result["platform"]) in CLI_BROWSER_MACHINES}
            for name in ("before", "rollback", "cutover", "next", "undo")}
    later = {"theme": "light", "revision": cli_rule("a later revision", lambda value: value > home["user_data_zero_loss"]["before"]["revision"], int)}
    older = {"version": old, "head_cid": CLI_CID, "release_files_unchanged": True, "home_kept": True}

    def rolled_back(name):
        phases, killed, _ = CLI_CRASH_CASES[name]
        routes = cli_crash_routes(name, old)
        return {"phase": cli_rule("a phase before the cutover", lambda value: value in phases), "sigkill": killed, "version": old,
                "recovery": cli_rule("a known recovery", lambda value: value in routes), "snapshot_sha256": CLI_SHA256, "restored_sha256": CLI_SHA256,
                "snapshot_sha256_matches": True, "user_data_preserved": True,
                **({"journal_phase": cli_rule("staging before restart", lambda value: value in CLI_BEFORE_RESTART)}
                   if name == "staging" and cli_stable_start(old) else {}),
                **({"clean_teardown": True} if name == "cli" else {})}

    # The runs' own setups, and the Runtime lock that each installed Home left behind.
    seeds = (*CLI_REFUSALS, CLI_INSTALLER_CASE)
    setups = {"m1-setup": "old", "contact-setup": "old", "crash-setup": "old", "initial-home-setup": "old", **{"seed-setup-" + case: "new" for case in seeds},
              **({"ubuntu-setup": "new"} if linux else {})}
    engine_recovery = cli_engine_recovery_needed(result["platform"], old)
    if engine_recovery:
        setups["engine-setup"] = "old"
    locks = {*setups, "m1-install", "m1-version", "main-identity", "contact-install", "contact-version", "contact-identity",
             "crash-install", "crash-version", "crash-identity", "initial-home-install",
             "initial-home-version", "initial-home-identity", "m2-check", "m2-apply", "m2-version", "m2-repeat", "m2-repeat-noop",
             "m2-check-wrong-signer-head", "m2-check-wrong-signer-release", *("m2-" + case for case in seeds),
             *(start + case + end for case in seeds for start, end in (("seed-", ""), ("seed-version-", ""), ("seed-", "-identity"))),
             *(("ubuntu-install", "ubuntu-version", "ubuntu-identity", "ubuntu-update", "ubuntu-updated-version") if linux else ())}
    if engine_recovery:
        locks.update(("engine-install", "engine-recovery"))
    lock = {"addr": "offline", "pid": CLI_PID, "role": "principal-root-upgrade", "status": "released"}
    # Since 2.1 the lock also says when its program was born. In a Home that 2.0.2 set up, it says so from the first update on.
    silent = {label for label in locks if label.startswith(("m1-", "contact-", "crash-", "initial-home-", "engine-install", "engine-setup")) or label in
              ("main-identity", "m2-check", "m2-apply", "m2-version", "m2-repeat", "m2-repeat-noop")} \
        if cli_version_order(old) <= cli_version_order("2.0.2") else set()
    born = {**lock, "process_birth": cli_pattern("when a program began", "[A-Za-z0-9.:-]+")}
    commands = {*locks, *refused, *ends, "initial-home-start", "fresh-home-start", "undo-home-start", "undo-rollback", "undo-version", "cold-restored",
                "home-system", "cli-crash-home", "cli-system", "cli-restored", "v3-did", "v3-bundle-sign", "v3-trust-mode", "v3-bundle-stage",
                "v3-bundle-run", "v3-lock-status", "holder-identity", "holder-kubo-init", "cutover-version", "previous-did", *CLI_CONTACT_COMMANDS,
                *(("ubuntu-home",) if linux else ()), *(("engine-home",) if engine_recovery else ())}
    holders = {label for label in owned if re.fullmatch("holder-[0-9]+", label)}

    def refusal(label, case):
        return reply(label, status="passed", preserved=True, boundary=cli_refusal_boundary(case))
    apps = {path.split("/")[1] for path in result["candidate_support"] if path.startswith("capsules/")}
    m1 = {"positive": reply("m1-install", status="passed"), **{case: refusal("m1-" + case, case) for case in CLI_REFUSALS}}
    if engine_recovery:
        m1["engine-recovery"] = reply("engine-recovery", status="passed", before=CLI_SHA256, after=CLI_SHA256,
                                      document_sha256=CLI_DOCUMENT_SHA256, home_exit=0,
                                      home={"generation": CLI_GENERATION, "authenticated_health": True, "no_open": True})
    m2 = {"check": reply("m2-check", status="passed"), "apply": reply("m2-apply", status="passed", old_helpers_left=CLI_FORMER),
          "repeat": reply("m2-repeat", status="passed", custody_additions=cli_rule(
              "one archive and one receipt for each app of the release, and their ledger", lambda rows: rows == sorted(set(rows))
              and len(rows) == 2 * len(apps) + 2 and sum(re.fullmatch(r"capsules/\.archives/[0-9a-f]{64}", row) is not None for row in rows) == len(apps)
              and {"capsules/install-cids.json", "capsules/.install-cids.lock", *("capsules/." + app + ".elastos-install-cid" for app in apps)}
              <= set(rows), list)),
          "repeat-noop": reply("m2-repeat-noop", status="passed"), **{case: refusal("m2-" + case, case) for case in seeds},
          **{case + "-check": refusal("m2-check-" + case, case) for case in ("wrong-signer-head", "wrong-signer-release")}}
    if linux:
        m2[CLI_UBUNTU_CASE] = {"status": "passed", "umask": "002", "group_writable": [".local", ".local/bin", ".local/share"], "home_exit": 0,
                               "home": {"generation": CLI_GENERATION, "authenticated_health": True, "no_open": True},
                               "update": {"from": target, "to": next_version}}
    released = dict.fromkeys(("reaped", "groups_absent", "ports_released", "locks_released", "coordinates_removed", "data_preserved"), True)
    optional = {"target_version": target} if "target_version" in result else {}
    built_before = "built_by" in result["build"]
    reference = cli_pattern("this run's reference", ("local-rehearsal:" if local else "ci-rehearsal:") + "[A-Za-z0-9._:/-]+")
    return {
        "schema": "elastos.update-hop.result/v1", "status": "passed", "mode": CLI_MODE, "proof_kind": "real-runtime", **optional,
        "proof_scope": "local-rehearsal" if local else "ci-rehearsal", "approval": CLI_APPROVAL, "channel": "canary",
        "platform": cli_rule("a release platform", lambda value: value in CLI_PLATFORMS), "reference": reference, "retrieval_reference": "",
        "signer_did": cli_pattern("a publisher identity", "did:key:z6Mk[1-9A-HJ-NP-Za-km-z]{44}"), "manifest_sha256": CLI_SHA256,
        "started_at": cli_pattern("a time in UTC", r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]{8}(\.[0-9]+)?\+00:00"), "source": source,
        "previous_release": {**{key: pin[key] for key in ("version", "release_cid", "release_sha256")}, "old_helpers": CLI_FORMER},
        "old": {"version": old, "source": source, "binary_sha256": CLI_SHA256, "version_environment": None},
        "new": {"version": target, "source": source, "binary_sha256": CLI_SHA256, "version_environment": target},
        "build": {"schema": "elastos.update-hop.build/v1", "status": "passed", "source": source, **optional,
                  "command": cli_rule("a build command of this source", lambda value: result["platform"] in CLI_PLATFORMS
                                      and value in cli_build_commands(result["platform"]), list),
                  **({"built_by": CLI_BUILT_BY} if built_before else {}),
                  **({"proof_scope": "local-rehearsal", "reference": reference} if local else {}),
                  # The Mac job adds these after its build (source-home-macos in ci.yml).
                  **({} if linux or local or built_before else {"intermediates": {
                      "directory": cli_pattern("the Mac build folder", "/.+/source-home-macos-build"), "initially_absent": True,
                      "target_directory": cli_pattern("the Mac target folder", "/.+/source-home-macos-target"), "source": source}}),
                  "cleanup": cleanup(lambda labels: labels == {"old-version", "new-version", CLI_SYSTEM_PHASE + "-version", *((CLI_NEVER_READY + "-version",) if never_ready else ()),
                                                             *(() if built_before else ("build-next", "build-system", *(("build-never-ready",) if never_ready else ())))}),
                  "old": program(old, release_sha256=pin["release_sha256"], version_environment=None),
                  "new": program(target, version_environment=target),
                  CLI_SYSTEM_PHASE: program(next_version, version_environment=next_version),
                  **({CLI_NEVER_READY: program(next_version, version_environment=next_version, planted=list(CLI_NEVER_READY_PLANT))}
                     if never_ready else {})},
        "candidate_support": cli_rule("the sorted files of the new release", lambda rows: len(rows) > 0 and rows == sorted(set(rows))
                                      and all(CLI_PATH.test(row) for row in rows), list),
        "transport": {"m2_http_fallback_requests": 0, "installer_bootstrap_closed": True, "bootstrap_errors": 0},
        "holder_output": cli_rule("the clean output of every publisher phase", lambda rows: len(rows) > 0 and all(
            set(row) == {"label", "clean", "stdout_sha256", "stderr_sha256"} and row["clean"] is True and CLI_SHA256.test(row["stdout_sha256"])
            and CLI_SHA256.test(row["stderr_sha256"]) for row in rows) and sorted(row["label"] for row in rows) == sorted(holders), list),
        "cleanup": cleanup(lambda labels: labels == commands | holders),
        "setup": {label: reply(label, status="passed", release=release) for label, release in setups.items()},
        # A refused fresh install leaves no Home, so no lock either.
        "coordination": {**{label: lock if label in silent else born for label in locks}, **{"m1-" + case: {"status": "absent"} for case in CLI_REFUSALS}},
        "crash_rollback": {**{name: rolled_back(name) for name in CLI_CRASH_CASES}, "snapshot_sha256_matches": True, "user_data_preserved": True,
                           "cutover": {"version": target, "user_data_preserved": True, "clean_teardown": True}},
        "paths": {"m2-discovery": {"status": "passed", "checks": m2}, "m1-install": {"status": "passed", "checks": {**m1, "initial-home": {
            "status": "passed", "proof_scope": "installed-initial-home", "support_scope": "frozen-source-home", "authenticated_health": True,
            "home_url": "http://localhost:8090/home/", "api_url": cli_pattern("a loopback address", r"http://127\.0\.0\.1:[1-9][0-9]{3,4}"),
            "generation": CLI_GENERATION, "controller": process, "host": process, "controller_sha256": CLI_SHA256,
            **dict.fromkeys(("controller_receipt_sha256", "gateway_coords_sha256", "home_sha256", "controller_stdout_sha256",
                             "controller_stderr_sha256"), CLI_SHA256),
            "controller_exit": 0, "cleanup": {"controller_exit": 0, **released},
            "desktop_opener": {"suppressed": True, "sha256": CLI_SHA256, "manual_ux": "requires operator acceptance"},
            "interruption": {"phase": cli_rule("a phase before the cutover", lambda value: value in ("downloading", "verifying")), "cleaned": True,
                             "staged": cli_rule("a file of the new release", lambda value: cli_staged_inventory_file(value, result["candidate_support"]))},
            "system": {
                "did_provider_started": True, "host": process,
                "published_system": {"phase": "updated", "from": old, "to": target, "host": process},
                "updater_from_before": {"update_kept_back": True, "keys_unchanged": True, "replaced_by_fresh_start": True},
                "installer_required": {"phase": "failed", "home_kept": True, "support_unchanged": True, "message": install},
                "provider_warnings": {"before": CliEach(CLI_TEXT, 0), "new": [], "after": CliEach(cli_rule(
                    "a warning from before the update", lambda value: value in system["provider_warnings"]["before"]), 0)},
                "stages": {
                    "up-to-date": stage(old, status="Home is up to date."), "new-offer": stage(old, target, "Fixture new"),
                    "retry-offer": stage(old, target, "Fixture new"), "updated": updated("updated", target),
                    "updater-offer": stage(target, next_version, "Fixture tampered-binary", CLI_OFFERED),
                    "updater-from-before": stage(target, next_version, "Fixture tampered-binary", cli_rule(
                        "the way to a fresh start", lambda value: value.endswith("Stop Home and start it again, then select Update.")), True),
                    "tampered-offer": stage(target, next_version, "Fixture tampered-binary", CLI_OFFERED),
                    "refused": stage(target, next_version, "Fixture tampered-binary", cli_rule("a new message", lambda value:
                                     value.strip() and value != system["stages"]["tampered-offer"]["status"]), True),
                    "installer-offer": stage(target, next_version, "Fixture " + CLI_INSTALLER_CASE, CLI_OFFERED),
                    "installer-required": stage(target, next_version, "Fixture " + CLI_INSTALLER_CASE, install, True),
                    "next-offer": stage(target, next_version, "Fixture " + CLI_SYSTEM_PHASE, CLI_OFFERED),
                    "next-updated": updated("next-updated", next_version), "post-update-item": later}},
            "undo": {
                "status": "passed", "from": next_version, "version": target, "head_cid": CLI_CID,
                "refused_plain_update": reply("undo-plain-update", boundary="older than installed release"), "rollback": reply("undo-rollback"),
                "refused_closed_home": reply("undo-closed-home", boundary=cli_passphrase_undo_refusal(next_version, old), version=old,
                                             head_cid=CLI_CID, home_files_unchanged=True),
                "refused_pre_records": reply("undo-pre-records", boundary=cli_passphrase_undo_refusal(target, old), **older),
                "refused_unsigned_rollback": reply("undo-unsigned-rollback", boundary=CLI_UNSIGNED_REFUSAL, **older),
                "readiness": {"generation": CLI_GENERATION, "controller_sha256": CLI_SHA256, "authenticated_health": True},
                "user_data": {"before_update": sorted(("capsules/sentinel", "config", "fixture-tools", "state", *CLI_V3_DATA)),
                              "after_update": ["state/written-after-update", cli_rule("the staged app", lambda value:
                                               value == CLI_BUNDLE_STORE + "/" + home["v3_migration"]["admission"]["cid"])]},
                "account": {"written": later, "after_undo": {**later, "same_account": True}}},
            "post_update_rollback": {"event": "update.rollback.automatic", "from": next_version, "to": target, "authenticated_health": True,
                                     "preserved": True, "v3_paths": list(CLI_V3_DATA), "elapsed_ms": cli_rule(
                                         "within the time for a crash", lambda value: 0 <= value <= CLI_CRASH_RETURN_SECONDS * 1000, int)},
            **({"never_ready_first": gave_up(old)} if never_ready else {}),
            **({"never_ready": {**gave_up(target), "event": "update.rollback.automatic", "v3_paths": list(CLI_V3_DATA)}}
               if never_ready and "new" in cli_meets_never_ready() else {}),
            "contact_message": {"delivered": True, "answered": True, "document_received": True},
            "seen_by_person": {step: {"desk": True, "phone": True} for step in CLI_SEEN},
            "user_data_zero_loss": {**data, "localhost_file_sha256_matches": True},
            "v3_migration": {
                "admission": {"cid": CLI_CID, "accepted": True, "kept_after_rollback": True, "changed_refused": CLI_CHANGED_REFUSAL,
                              "untrusted_refused": CLI_UNTRUSTED_REFUSAL},
                "key_custody": {"did_unchanged": True, "device_key_private": True, "locked": False, "kek_backend": CLI_KEY_BACKEND},
                "workers": dict.fromkeys(("did_provider_started", "component_worker_installed", "component_worker_ready"), True),
                "app_kit": {"signed_app_ended": "ok", "library_document_stages": sorted(("before", "rollback", "cutover", "next", "undo"))}}}}}}}


def cli_check_good_result(result, target, next_version):
    differences = list(cli_differences(result, cli_good_result(result, target, next_version))) or list(cli_broken_ties(result))
    need(not differences, "the result is not the described good one: " + "; ".join(differences[:8])
         + (f"; and {len(differences) - 8} more" if len(differences) > 8 else ""))


def cli_check_result(result, platform):
    """The verdict on a run: it catches broken runs and records that were mixed up. It does not
    detect evidence written to deceive; whoever can write a whole result can write a good one.
    A damaged record is a refusal too, never a crash of the checker."""
    try:
        return cli_judge_result(result, platform)
    except (AttributeError, IndexError, KeyError, TypeError) as error:
        raise ValueError("the result lacks a record or holds one of another kind: " + repr(error)) from error


def cli_judge_result(result, platform):
    """The CI verdict on a run's result.json, which the job summary shows: the journey passed
    along the supported path from the pinned published release (its System installed the
    release with changed support), this source's System refused a tampered offer, showed the
    install command for a release with an unknown component kind and applied the release after
    it, each CLI refusal held, the update added no provider warnings, and the hop was undone explicitly."""
    need(result.get("schema") == "elastos.update-hop.result/v1" and result.get("status") == "passed",
         "update hop failed: " + str(result.get("failure", "status " + str(result.get("status")))))
    need(platform in CLI_PLATFORMS and result.get("platform") == platform,
         "the result is not for this host's release platform")
    local = result.get("proof_scope") == "local-rehearsal"
    need(set(result["paths"]) == {"m1-install", "m2-discovery"}, "unknown or missing path")
    home = result["paths"]["m1-install"]["checks"]["initial-home"]
    need(home["system"].get("did_provider_started") is True,
         "the updated Home did not start the confined DID helper")
    new = home["system"]["provider_warnings"]["new"]
    need(not new, "the update added provider warnings: " + "; ".join(new))
    previous = result.get("previous_release")
    need(previous is not None and result["old"]["version"] == previous["version"],
         "the hop did not start from the pinned published release")
    need(cli_version_order(previous["version"]) >= cli_version_order(CLI_SYSTEM_INSTALLS_CHANGED_SUPPORT),
         "the pinned release " + previous["version"] + " cannot install changed support from System; pin "
         + CLI_SYSTEM_INSTALLS_CHANGED_SUPPORT + " or later")
    if "target_version" in result or CLI_TARGET_ENV in os.environ:
        need(previous["version"] == cli_previous_pin()["version"], "hop target requires the pinned starting version")
    target = cli_next_version(previous["version"], result.get("target_version"))
    need(result["new"]["version"] == target, "installed release differs from the hop target version")
    need(cli_recorded_target(result, previous["version"]) == target, "result target version differs")
    cli_check_build_versions(result.get("build"), target, previous["version"])
    published = home["system"].get("published_system", {})
    need(published.get("phase") == "updated" and published.get("from") == previous["version"]
         and published.get("to") == result["new"]["version"],
         "the published release's System did not install the release with changed support")
    stages, next_version = home["system"]["stages"], cli_advance_version(target)
    interruption = home.get("interruption", {})
    need(interruption.get("phase") in ("downloading", "verifying") and interruption.get("cleaned") is True
         and cli_staged_inventory_file(interruption.get("staged"), result.get("candidate_support")),
         "missing support staging and recovery proof")
    retry = stages.get("retry-offer", {})
    need(retry.get("current_version") == previous["version"] and retry.get("new_version") == target,
         "the recovered Home did not offer the same upgrade")
    need(stages["refused"]["current_version"] == result["new"]["version"]
         and stages["next-updated"]["current_version"] == next_version,
         "System did not refuse the tampered offer and then apply " + next_version)
    # The unknown-kind offer (#89): System showed the install command on the current version,
    # never "not valid", and the same Home kept the installed release, its trust and support.
    shown, installer = stages.get("installer-required", {}), home["system"].get("installer_required", {})
    need("installer-offer" in stages and shown.get("current_version") == result["new"]["version"]
         and CLI_INSTALL_COMMAND in shown.get("status", "") and "not valid" not in shown.get("status", "")
         and installer.get("phase") == "failed" and installer.get("home_kept") is True
         and installer.get("support_unchanged") is True,
         "System did not show the install command for a release with an unknown component kind, unchanged")
    need(all(path["checks"][case]["status"] == "passed" for path in result["paths"].values() for case in CLI_REFUSALS)
         and result["paths"]["m2-discovery"]["checks"].get(CLI_INSTALLER_CASE, {}).get("status") == "passed",
         "a CLI refusal did not hold")
    applied = result["paths"]["m2-discovery"]["checks"]
    need(all(isinstance(applied.get(case), dict) and applied[case].get("status") == "passed" and applied[case].get("exit") == 0
             for case in ("apply", "repeat", "repeat-noop")), "the command-line update did not install and repeat")
    # A Linux hop also proves the default Ubuntu account layout. The result names this runner's
    # release platform, so a missing or other platform cannot skip the Ubuntu case.
    ubuntu = result["paths"]["m2-discovery"]["checks"].get(CLI_UBUNTU_CASE, {})
    need(not platform.endswith("-linux") or (ubuntu.get("status") == "passed"
         and ubuntu["home"]["authenticated_health"] and ubuntu["update"]["to"] == next_version),
         "the default Ubuntu account layout (umask 002, group-writable ~/.local) did not install, start and update")
    undo = home.get("undo", {})
    need(undo.get("status") == "passed" and undo.get("from") == next_version and undo["version"] == result["new"]["version"]
         and undo["refused_plain_update"]["exit"] != 0 and undo["refused_plain_update"].get("timed_out") is False
         and undo["rollback"]["exit"] == 0,
         "the explicit Undo between releases with signed records did not pass")
    for key, boundary in (("refused_pre_records", cli_passphrase_undo_refusal(target, previous["version"])),
                          ("refused_unsigned_rollback", CLI_UNSIGNED_REFUSAL)):
        refusal = undo.get(key)
        need(isinstance(refusal, dict) and type(refusal.get("exit")) is int and refusal["exit"] != 0
             and refusal.get("timed_out") is False and refusal.get("version") == previous["version"]
             and refusal.get("boundary") == boundary and refusal.get("release_files_unchanged") is True
             and refusal.get("home_kept") is True, "missing or invalid rollback refusal: " + key)
    crash = home.get("post_update_rollback", {})
    need(crash.get("event") == "update.rollback.automatic" and crash.get("from") == next_version
         and crash.get("v3_paths") == list(CLI_V3_DATA)
         and crash.get("to") == target and type(crash.get("elapsed_ms")) is int and 0 <= crash["elapsed_ms"] <= CLI_CRASH_RETURN_SECONDS * 1000
         and crash.get("authenticated_health") is True and crash.get("preserved") is True, "automatic rollback proof differs")
    cli_check_user_data(home.get("user_data_zero_loss"), stages)
    cli_check_v3_migration(home)
    cli_check_crash_rollback(result.get("crash_rollback"), previous["version"], target)
    cleanup = result.get("cleanup")
    need(isinstance(cleanup, dict) and cleanup.get("passed") is True and cleanup.get("remaining_pids") == [],
         "crash journey left fixture processes behind")
    cli_check_good_result(result, target, next_version)
    return {"status": "passed", **({"proof_scope": "local-rehearsal"} if local else {}),
            "from": previous["version"], "to": result["new"]["version"], "next": next_version,
            "system_refused": "tampered-binary", "cli_refused": {name: list(CLI_REFUSALS) for name in result["paths"]},
            "cli_installer_required": CLI_INSTALLER_CASE, "system_installer_required": CLI_INSTALLER_CASE,
            "provider_warnings_new": [], "undo": {"version": undo["version"], "plain_update_refused": True,
                                                   "pre_records_rollback_refused": previous["version"],
                                                   "unsigned_rollback_refused": previous["version"]}}


def main():
    global CLI_PREVIOUS_PIN
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("operation", choices=("inspect", "run", "compare", "prepare-ci-disk", "pin-previous-release", "fetch-previous-release",
                                              "install-previous-release", "build-source-release", "keep-source-release", "later-source", "build-ci-hop", "generate-ci-hop", "check-result",
                                              "pin-oldest-release", "check-oldest-start"))
    parser.add_argument("input", type=Path, nargs="?")
    parser.add_argument("output", type=Path, nargs="?")
    parser.add_argument("--root", type=Path, help="physical downloaded CLI fixture root")
    parser.add_argument("--runtime", type=Path, help="built Runtime for CI refusal generation")
    parser.add_argument("--next-runtime", type=Path, help="compiled Runtime for the release after the published one")
    parser.add_argument("--system-runtime", type=Path, help="compiled Runtime for the release after that, which System applies")
    parser.add_argument("--build-receipt", type=Path, help="exact CI Runtime build receipt")
    parser.add_argument("--support-home", type=Path, help="built source-home data directory for CI refusal generation")
    parser.add_argument("--previous", type=Path, help="fetch- or install-previous-release output: the pinned published release")
    parser.add_argument("--from-stable", action="store_true", help="start the additional UPG-1 journey at the fixed 2.0.2 release")
    parser.add_argument("--target-version", help="expected first upgrade for build, generation, inspection, run and result checks")
    parser.add_argument("--localhost-metadata", type=Path, help="original qualified localhost capsule metadata archive")
    parser.add_argument("--local-rehearsal", metavar="REFERENCE", help="approved local-rehearsal:<source-commit>:<fixture-name> selector")
    parser.add_argument("--never-ready", action="store_true", help="also build the release whose Home never becomes ready")
    parser.add_argument("--never-ready-runtime", type=Path, help="that release's program")
    parser.add_argument("--bundle-cid", type=Path, help="generate-ci-hop: the built bundle-cid program; without it Cargo builds one")
    parser.add_argument("--kubo-cache", type=Path, help="build- and keep-source-release: the folder of scripts/ci-kubo-cache.py")
    parser.add_argument("--shipped", action="store_true", help="build-ci-hop with built programs: they are for a release's target")
    args = parser.parse_args()
    os.umask(0o077)
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt("terminated")))
    configured = os.environ.get(CLI_TARGET_ENV)
    regular_pin = CLI_PREVIOUS_PIN
    try:
        if args.from_stable:
            need(args.operation in ("fetch-previous-release", "build-ci-hop", "generate-ci-hop", "inspect", "run", "check-result"),
                 "stable release applies only to the upgrade journey")
            need(not os.environ.get(CLI_PIN_ENV), "conflicting previous release pin")
            CLI_PREVIOUS_PIN = Path(__file__).with_name("update-hop-stable-release.json")
            need(cli_previous_pin()["version"] == "2.0.2", "expected the published 2.0.2 release")
        if args.target_version is not None:
            need(args.operation in ("later-source", "build-ci-hop", "generate-ci-hop", "inspect", "run", "check-result"),
                 "target version applies only to upgrade operations")
            need(configured is None or args.target_version == configured, "configured hop target version differs")
            os.environ[CLI_TARGET_ENV] = args.target_version
        need(args.localhost_metadata is None or args.operation == "generate-ci-hop",
             "localhost metadata input applies only to fixture generation")
        need(args.bundle_cid is None or args.operation == "generate-ci-hop", "bundle-cid applies only to fixture generation")
        if args.local_rehearsal is not None:
            need(args.operation in ("build-ci-hop", "generate-ci-hop", "inspect", "run"),
                 "local rehearsal applies only to CLI fixture build, generation, inspect and run")
        if args.operation in ("prepare-ci-disk", "pin-previous-release", "pin-oldest-release", "check-oldest-start"):
            need(all(value is None for value in (args.input, args.output, args.root, args.runtime, args.next_runtime, args.system_runtime, args.build_receipt, args.support_home, args.previous)), "this operation has fixed inputs")
            print(json.dumps({"prepare-ci-disk": cli_prepare_ci_disk, "pin-previous-release": cli_pin_previous_release,
                              "pin-oldest-release": cli_pin_oldest_release, "check-oldest-start": cli_check_oldest_start}[args.operation]()))
            return 0
        need(args.input is not None, "fixture input required")
        if args.operation == "fetch-previous-release":
            need(args.output is not None and args.root is None, "previous release fetch requires a cache and a fresh output")
            print(json.dumps(cli_fetch_previous_release(args.input, args.output)))
            return 0
        if args.operation == "install-previous-release":
            need(args.output is not None and args.root is None, "previous release install requires a fresh Home and output")
            print(json.dumps(cli_install_previous_release(args.input, args.output)))
            return 0
        if args.operation in ("build-source-release", "keep-source-release"):
            need(args.output is not None and args.kubo_cache is not None, "a release from source requires two folders and Kubo's cache")
            build = cli_build_source_release if args.operation == "build-source-release" else cli_keep_source_release
            print(json.dumps(build(args.input, args.output, args.kubo_cache)))
            return 0
        if args.operation == "check-result":
            recorded = cli_json(args.input)
            need(recorded.get("proof_scope") != "local-rehearsal" or not (os.environ.get("CI") or os.environ.get("GITHUB_ACTIONS")),
                 "a local rehearsal is not CI's own result")
            print(json.dumps(cli_check_result(recorded, cli_host_platform())))
            return 0
        if args.operation == "build-ci-hop":
            programs = {"new": args.next_runtime, CLI_SYSTEM_PHASE: args.system_runtime, CLI_NEVER_READY: args.never_ready_runtime}
            ready = args.runtime is None and all(programs.values())
            need((args.runtime is not None or ready) and args.previous is not None and args.output is None and args.root is None,
                 "hop build requires a Runtime, or the three built ones, and the previous release")
            print(json.dumps(cli_build_hop(args.input, args.runtime, args.previous, args.local_rehearsal, args.target_version,
                                          never_ready=args.never_ready or ready, **({"programs": programs, "shipped": args.shipped} if ready else {}))))
            return 0
        if args.operation == "later-source":
            print(json.dumps(cli_later_source(args.input, args.target_version)))
            return 0
        if args.operation == "generate-ci-hop":
            need(all(path is not None for path in (args.runtime, args.next_runtime, args.system_runtime, args.build_receipt, args.support_home, args.previous))
                 and args.output is None and args.root is None,
                 "hop generation requires the three Runtimes, build receipt, support-home and previous release inputs")
            print(json.dumps(cli_generate_hop(args.input, args.runtime, args.next_runtime, args.system_runtime, args.build_receipt, args.support_home,
                                             args.previous, args.local_rehearsal, args.localhost_metadata, args.target_version,
                                             never_ready_runtime=args.never_ready_runtime, bundle_cid=args.bundle_cid)))
            return 0
        value = read(args.input)
        if args.target_version is not None:
            need(value.get("mode") == CLI_MODE, "target version applies only to CLI fixtures")
        if args.local_rehearsal is not None:
            need(value.get("mode") == CLI_MODE, "local rehearsal applies only to CLI fixtures")
        if args.root is not None:
            need(value.get("mode") == CLI_MODE, "--root applies only to CLI fixtures")
            value["root"] = str(args.root)
        if args.operation == "run":
            need(args.output is not None and args.output.is_absolute(), "run requires a new absolute receipt directory")
            return cli_run(value, args.output, args.local_rehearsal) if args.local_rehearsal is not None else run(value, args.output)
        if args.local_rehearsal is not None:
            result = cli_inspect(value, args.local_rehearsal)
        else:
            result = inspect(value) if args.operation == "inspect" else compare(value)
        print(json.dumps(result, indent=2))
        return 0
    except (OSError, ValueError, TypeError, KeyError, StopIteration, subprocess.SubprocessError) as error:
        reason = cli_safe_error(error) if isinstance(locals().get("value"), dict) and value.get("mode") == CLI_MODE else str(error)
        result = {"status": "unavailable", "reason": reason}
        if hasattr(error, "capacity"):
            result["capacity"] = error.capacity
        print(json.dumps(result), file=sys.stderr)
        return 2
    finally:
        CLI_PREVIOUS_PIN = regular_pin
        if args.target_version is not None and configured is None:
            os.environ.pop(CLI_TARGET_ENV, None)


if __name__ == "__main__":
    sys.exit(main())
