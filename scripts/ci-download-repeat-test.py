#!/usr/bin/env python3
"""Every download that CI makes is fetched again when its connection breaks, and a wrong file never is.

DownloadsTest reads the workflows and every script that they reach, and finds a download that
nothing repeats. CurlTest runs the options of each curl that it found against a server on this
machine that breaks connections or sends other bytes. RepeatDownloadTest does the same for the
script that repeats the other programs, scripts/repeat-download.py.
"""
import ast
import functools
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import threading
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / "scripts/repeat-download.py"
CI = ".github/workflows/ci.yml"
FEWEST_REPEATS = 5
TRACKED = set(subprocess.run(["git", "-C", str(ROOT), "ls-files"], check=True, capture_output=True,
                             text=True).stdout.splitlines()) | {"scripts/repeat-download.py"}
SCRIPTS = {name for name in TRACKED if name.endswith((".sh", ".py", ".mjs", ".js", ".cjs"))
           and "/vendor/" not in name and not name.startswith("third-party/")}
# Compose names this file by its folder only.
ALSO = {"deploy/custody-host/Dockerfile"}


@functools.lru_cache(maxsize=None)
def is_test(name):
    """A test's text holds commands that are only examples."""
    return re.search(r"(?:[-_.]tests?\.\w+|/test_[^/]*)$", name) is not None


@functools.lru_cache(maxsize=None)
def reached():
    """The workflows, the local actions and every script that a line of one of them names, by its
    path in the repository or by its name in the same folder. A name in a message counts too: that
    is the strict side."""
    queue = sorted(name for name in TRACKED if name.startswith(".github/") and name.endswith((".yml", ".yaml"))) + sorted(ALSO)
    found = set(queue)
    while queue:
        name = queue.pop()
        for line in (ROOT / name).read_text(errors="replace").splitlines():
            if line.lstrip().startswith(("#", "//", "*")):
                continue
            for token in re.findall(r"[\w./-]+", line):
                parts = token.strip("/").split("/")
                for tail in ("/".join(parts[start:]) for start in range(len(parts))):
                    for script in (tail, os.path.normpath(f"{os.path.dirname(name)}/{tail}")):
                        if script in SCRIPTS and script not in found and not is_test(script):
                            found.add(script)
                            queue.append(script)
    return frozenset(found)


# A loop that is there to repeat, not one over different files.
REPEATS = re.compile(r"^(?:for try in 1 2 3 4 5; do|while true; do|while \(\( quiet_polls < 2 \)\); do)$")


def shell_lines(text):
    """(line, whether it stands in a repeating loop). Continued lines are one line, comments are none."""
    loops = []
    for line in re.sub(r"[ \t]*\\\n[ \t]*", " ", text).splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if re.match(r"(?:for|while|until)\b", line) and not re.search(r"\bdone\b", line):
            loops.append(REPEATS.match(line) is not None)
        elif re.match(r"done\b", line) and loops:
            loops.pop()
        yield line, any(loops)


def python_lines(text):
    """The commands in a Python file, written as shell lines: every list of words."""
    def walk(node, repeats):
        repeats = repeats or (isinstance(node, ast.For) and any(isinstance(part, ast.Try) for part in node.body))
        if isinstance(node, (ast.List, ast.Tuple)) and len(node.elts) > 1:
            yield " ".join(str(part.value) if isinstance(part, ast.Constant)
                           else part.value.id if isinstance(part, ast.Starred) and isinstance(part.value, ast.Name)
                           else next((str(leaf.value) for leaf in ast.walk(part) if isinstance(leaf, ast.Constant)
                                      and str(leaf.value).endswith("repeat-download.py")), "$x")
                           for part in node.elts), repeats
        for part in ast.iter_child_nodes(node):
            yield from walk(part, repeats)
    yield from walk(ast.parse(text), False)


def node_lines(text):
    for program, words in re.findall(r"""\(\s*["']([\w-]+)["']\s*,\s*\[([^\]]*)\]""", text):
        yield " ".join([program, *re.findall(r"""["'`]([^"'`]*)["'`]""", words)]), False


def lines(name, text):
    if name.endswith(".py"):
        return list(python_lines(text))
    return list(node_lines(text) if name.endswith((".mjs", ".js", ".cjs")) else shell_lines(text))


def options(line):
    """curl's options of a line, without its addresses, its output file and what follows the command."""
    # Not shlex: the command can stand inside the quotes of a longer line.
    words = [word.replace('"', "").replace("'", "") for word in
             re.findall(r"""(?:"[^"]*"|'[^']*'|[^\s"';|]|["'])+|[;|]""", line[line.index("curl ") + 5:])]
    result = []
    values = {"--connect-timeout", "--max-time", "--retry", "--retry-delay", "--retry-max-time", "--speed-time",
              "--speed-limit", "--max-filesize", "--proto", "--proto-redir", "-o", "--output"}
    while words and words[0] not in (";", "|", "||", "&&", "}"):
        word = words.pop(0)
        if word in values:
            result.append((word, words.pop(0)))
        elif word.startswith("-"):
            result.append((word, None))
    return result


def curl_repeats(line):
    given = dict(options(line))
    limit = "--max-time" in given or {"--speed-time", "--speed-limit"} <= set(given)
    return (int(given.get("--retry", 0)) >= FEWEST_REPEATS and "--retry-all-errors" in given
            and "--connect-timeout" in given and limit)


def helped(line, start):
    return "repeat-download.py" in line[:start] or '"${repeat[@]}"' in line[:start]


def apt_repeats(line):
    return any(int(count) >= FEWEST_REPEATS for count in re.findall(r"Acquire::Retries=(\d+)", line)) \
        or '"${apt[@]}"' in line  # its own line gives the options


GIT = r"\bgit\b(?: -[Cc] \S+)*"
# What a download looks like, and what repeats it.
RULES = {
    "curl": (re.compile(r"\bcurl (?=-)"), lambda line, start, repeats: curl_repeats(line[start:])),
    "git": (re.compile(GIT + r" (?:fetch|clone|pull|ls-remote|submodule)\b"),
            lambda line, start, repeats: repeats or helped(line, start)),
    "npm": (re.compile(r"\bnpm (?:ci|install|i|exec|pack)\b|\bnpx (?!--prefix )|\b(?:pnpm|yarn|corepack) "),
            lambda line, start, repeats: helped(line, start)),
    "docker": (re.compile(r"(?:\bdocker|\bpodman|\"\$engine\") pull\b"), lambda line, start, repeats: helped(line, start)),
    "brew": (re.compile(r"\bbrew (?:install|update|upgrade|tap|fetch|bundle)\b"),
             lambda line, start, repeats: helped(line, start)),
    # Rustup repeats a component by itself, but not the list that names the components.
    "rustup": (re.compile(r"\brustup (?:toolchain install|update|install)\b"),
               lambda line, start, repeats: helped(line, start)),
    "gh": (re.compile(r"\bgh (?:api|release|run|attestation|repo)\b"),
           lambda line, start, repeats: repeats or helped(line, start)),
    "apt": (re.compile(r"\bapt(?:-get)? (?:[^;|&]* )?(?:update|install)\b|(?:^| )apt=\(|\"\$\{apt\[@\]\}\""),
            lambda line, start, repeats: apt_repeats(line)),
    "other": (re.compile(r"\bwget |\bpip3? install\b|\bcargo (?:install|binstall)\b|\bgo install\b"),
              lambda line, start, repeats: helped(line, start)),
}
# (rule, file, a part of the line): why this line needs no repeat. A line that is gone must leave this list.
NO_REPEAT = {
    ("apt", "scripts/ci-apt-prerequisites.sh", "apt-get"):
        "the script tries two mirrors in rounds for ten minutes; scripts/ci-download-cache-test.py tests that",
    ("apt", "scripts/build/build-browser-vm-rootfs.sh", "apt-get"):
        "read as an input of the Browser image; CI does not build that image",
    ("other", "scripts/build/build-browser-vm-rootfs.sh", "pip install"):
        "read as an input of the Browser image; CI does not build that image",
    ("rustup", "scripts/cc2-cross-os-cid-check.sh", 'refuse("no-library"'): "the text of an expected refusal",
    ("curl", "scripts/install.sh", "curl -fsSL"): "the installer prints this command",
    ("curl", "scripts/install.sh", "--retry-all-errors --version"): "asks curl whether it knows the option; it fetches nothing",
    ("curl", "scripts/install.sh", "curl --proto"):
        "the installer's own calls give the repeat; scripts/install-bootstrap-test.py tests them",
    ("curl", "scripts/publish-release.sh", '"${gateway%/}/release-head.json"'): "a publisher reads what is published now",
    ("curl", "scripts/publish-release.sh", "--max-time 3 -K -"): "asks the Home on this machine",
    ("curl", "scripts/protected-content-installed-e2e-proof.sh", '"$url"'): "asks the Home on this machine",
    ("curl", "scripts/protected-content-installed-e2e-proof.sh", 'log "+ curl'): "the text of a log line",
    ("curl", "scripts/mac-source-home-restart.sh", '"$home_url"'): "asks the Home on this machine",
}
ON_THIS_MACHINE = re.compile(r"127\.0\.0\.1|localhost|--unix-socket")
# Python files that open an address themselves, and why that is enough.
OWN = "asks a program that the same run started"
OPENS = {
    "scripts/release-upstream-input.py": "six tries; scripts/release-upstream-input-test.py",
    "scripts/media-tools-build.py": "three tries; scripts/media-tools-retry-test.py",
    "scripts/update-hop-compare.py": "five tries for the published release; scripts/update-hop-compare-test.py. Else: " + OWN,
    "scripts/discover-source-bootstrap.py": "asks where a running node is now",
    "scripts/release-signer.py": "the custodian's tool says that GitHub is unavailable, and is started again by hand",
    "scripts/app-worker-acceptance.py": OWN, "scripts/ci-installed-journeys.py": OWN, "scripts/ci-two-nat-network.py": OWN,
    "scripts/helper-box-acceptance.py": OWN, "scripts/holder-idle-ci.py": OWN, "scripts/installed-engine-box.py": OWN,
    "scripts/v3-acceptance/app_journey.py": OWN, "scripts/v3-acceptance/v3home.py": OWN, "scripts/developer-site/walk.py": OWN,
    "scripts/v3-acceptance/real_browser.py": OWN + ". Else: one look whether the website of the walk answers; if not, the walk has no result",
}


def unrepeated(name, text, used=None):
    """(rule, line) of each download in a text that nothing repeats."""
    result = []
    for line, repeats in lines(name, text):
        for rule, (pattern, enough) in RULES.items():
            for match in pattern.finditer(line):
                if rule == "curl" and ON_THIS_MACHINE.search(line):
                    continue
                if match.group(0) == "wget " and re.findall(r"\w+://[^/:\"'\s]+", line) == ["http://127.0.0.1"]:
                    continue
                excuse = next((key for key in NO_REPEAT if key[:2] == (rule, name) and key[2] in line), None)
                if excuse:
                    if used is not None:
                        used.add(excuse)
                elif enough(line, match.start(), repeats):
                    if used is not None:
                        used.add((rule, name, line))
                else:
                    result.append((rule, line))
    return result


class DownloadsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.files = {name: (ROOT / name).read_text(errors="replace") for name in reached()}

    def test_every_download_that_ci_makes_is_repeated(self):
        used = set()
        bare = [f"{name}: {rule}: {line[:160]}" for name, text in sorted(self.files.items())
                for rule, line in unrepeated(name, text, used)]
        self.assertEqual(bare, [], "\nNothing repeats these downloads when their connection breaks. For curl: --retry 5 "
                         "--retry-all-errors --retry-delay 5 --connect-timeout 20 and --max-time. For another program: "
                         "python3 -I scripts/repeat-download.py in front of it.")
        self.assertEqual(set(NO_REPEAT) - used, set(), "a reason whose line is gone")
        # The search itself works: these downloads are there, and it sees them.
        seen = {(entry[0], entry[1]) for entry in used - set(NO_REPEAT)}
        for rule, name in (("curl", CI), ("curl", ".github/actions/rust-compile-cache/action.yml"),
                           ("curl", "scripts/build/build-llama-server-bundle.sh"),
                           ("curl", "scripts/pinned-model-consumer-proof.sh"), ("curl", "deploy/custody-host/Dockerfile"),
                           ("git", CI), ("git", "scripts/build/build-llama-server-bundle.sh"),
                           ("git", ".github/workflows/release-package.yml"), ("git", "scripts/media-tools-build.py"),
                           ("git", "scripts/update-hop-compare.py"), ("npm", CI), ("npm", "scripts/test-behaviour.sh"),
                           ("npm", ".github/workflows/v3-installed-paths.yml"), ("docker", CI),
                           ("docker", ".github/workflows/v3-installed-paths.yml"), ("brew", CI),
                           ("brew", "scripts/release-host-prerequisites.sh"), ("rustup", CI), ("gh", CI),
                           ("gh", ".github/workflows/release-package.yml"), ("apt", CI),
                           ("apt", ".github/workflows/release-package.yml"), ("apt", "scripts/release-host-prerequisites.sh"),
                           ("apt", "deploy/custody-host/Dockerfile")):
            self.assertIn((rule, name), seen)

    def test_a_download_without_the_repeat_is_found(self):
        flags = "--retry 5 --retry-all-errors --retry-delay 5 --connect-timeout 20 --max-time 60"
        good = {
            "curl": f'curl -fsSL {flags} -o file "$url"',
            "git": 'python3 -I scripts/repeat-download.py git -C "$src" fetch --depth=1 origin "$commit"',
            "npm": "python3 -I scripts/repeat-download.py npm ci --prefix tools",
            "docker": 'python3 -I scripts/repeat-download.py --limit 600 docker pull "$image"',
            "brew": "python3 -I scripts/repeat-download.py brew install ffmpeg",
            "rustup": "python3 -I scripts/repeat-download.py rustup toolchain install 1.91.0",
            "gh": "python3 -I scripts/repeat-download.py gh release download v1",
            "apt": "sudo apt-get -o Acquire::Retries=5 install -y just",
            "other": "python3 -I scripts/repeat-download.py pip install thing",
        }
        self.assertEqual(set(good), set(RULES))
        bad = {rule: [line.split("repeat-download.py ")[-1].replace("--limit 600 ", "")] for rule, line in good.items()}
        bad["curl"] = [good["curl"].replace(part, "") for part in
                       ("--retry-all-errors ", "--retry 5 ", "--connect-timeout 20 ", "--max-time 60 ")]
        bad["curl"] += [good["curl"].replace("--retry 5", "--retry 3"),
                        # As the container engine of cc2-repro-macos was fetched on 24 Dec 2026.
                        """get() { curl --fail --silent --show-error --location --proto '=https' --retry 3 --output "$1" "$2"; }"""]
        bad["apt"] = ["sudo apt-get update", "apt-get -o Acquire::Retries=2 update", "apt=(sudo apt-get)"]
        bad["npm"] += ["npx playwright@1.60.0 install", "npm ci && python3 -I scripts/repeat-download.py true"]
        bad["other"] += ["wget https://example.invalid/file", "wget http://127.0.0.1.example.invalid/file",
                         "wget http://127.0.0.1:1/a https://example.invalid/file", "pip install http://127.0.0.1:1/a"]
        self.assertEqual(unrepeated("scripts/new.sh", 'busybox wget -O /dev/null "http://127.0.0.1:$port/health"'), [])
        for rule, line in good.items():
            for text in (line, "run: " + line, line.replace(" ", " \\\n    ", 1)):
                self.assertEqual(unrepeated("scripts/new.sh", text), [], text)
        for rule, texts in bad.items():
            for line in texts:
                for text in (line, "- run: " + line, f"{line} # comment", f"for file in a b; do\n  {line}\ndone"):
                    self.assertEqual([found for found, _ in unrepeated("scripts/new.sh", text)][:1], [rule], text)
        # A loop that is there to repeat is enough for git and gh, whose answers are compared after it.
        self.assertEqual(unrepeated("scripts/new.sh", f"for try in 1 2 3 4 5; do\n{bad['git'][0]} && break\ndone"), [])
        # The same commands in Python and Node.
        fetch = 'subprocess.run(["git", "-C", folder, "fetch", url], check=True)'
        loop = "for attempt in range(3):\n    try:\n        {}\n    except OSError:\n        pass\n"
        for text, count in ((fetch, 1), (loop.format(fetch), 0),
                            (fetch.replace('"git"', 'sys.executable, "-I", str(root / "scripts/repeat-download.py"), "git"'), 0),
                            ('subprocess.run(["npm", "ci"])', 1), (loop.format('subprocess.run(["curl", "-fsSL", url])'), 1)):
            self.assertEqual(len(unrepeated("scripts/new.py", text)), count, text)
        self.assertEqual(len(unrepeated("scripts/new.mjs", 'spawnSync("npm", [\n  "install", `a@${b}`,\n], {});')), 1)
        self.assertEqual(unrepeated("scripts/new.sh", f"# {bad['npm'][0]}"), [])

    def test_a_python_file_that_opens_an_address_is_known(self):
        opening = re.compile(r"\burlopen\(|\burlretrieve\(|\bbuild_opener\(|\bHTTPS?Connection\(")
        self.assertEqual({name for name, text in self.files.items() if name.endswith(".py") and opening.search(text)},
                         set(OPENS), "say in OPENS what repeats this download, or that it is none")

    def test_programs_that_repeat_by_themselves_are_left_to_it(self):
        """Cargo, rustup's components and Playwright's browsers. Measured on 24 Dec 2026 with connections that
        broke in the middle of a file: Cargo 1.95.0 fetched it three times more and refused a wrong checksum at
        once, rustup 1.29.3 fetched a component again. Playwright 1.59.1 and 1.60.0 try a browser five times
        (retryCount in their installer)."""
        for name, text in self.files.items():
            for count in re.findall(r"(?:CARGO_NET_RETRY|RUSTUP_MAX_RETRIES|net\.retry)[\"']?\s*[:=]\s*[\"']?(\d+)", text):
                self.assertGreaterEqual(int(count), 3, name)
        for name in sorted(name for name in TRACKED if name.endswith(".cargo/config.toml")):
            self.assertNotRegex((ROOT / name).read_text(), r"(?m)^\s*(?:net\.)?(?:retry|offline)\s*=", name)
        read = {"1.59.1", "1.60.0"}
        pins = {version for text in self.files.values() for version in re.findall(r"\bplaywright(?:-core)?@(\d[\w.-]*)", text)}
        pins.add(json.loads((ROOT / "elastos/tools/browser-playwright-engine/package.json").read_text())["dependencies"]["playwright"])
        self.assertEqual(pins, read, "read in the new version's installer how often it tries a browser, then name it here")


class Broken(http.server.BaseHTTPRequestHandler):
    """Serves server.files. The first server.breaks[path] answers of a path end in the middle with a reset."""
    def log_message(self, *arguments):
        pass

    def do_GET(self):
        name = self.path.rsplit("/", 1)[-1]
        with self.server.lock:
            self.server.asked.append(name)
            broken = self.server.breaks.get(name, 0)
            self.server.breaks[name] = broken - 1
        body = self.server.files[name]
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if broken > 0:
            self.wfile.write(body[:len(body) // 2])
            self.wfile.flush()
            self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            self.connection.close()
        else:
            self.wfile.write(body)

    def finish(self):
        try:
            super().finish()
        except (OSError, ValueError):  # the reset connection is gone
            pass


class ServerTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Broken)
        self.server.daemon_threads = True
        self.server.handle_error = lambda *arguments: None
        self.server.lock, self.server.asked, self.server.breaks, self.server.files = threading.Lock(), [], {}, {}
        thread = threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.address = f"http://127.0.0.1:{self.server.server_port}"
        self.env = {name: value for name, value in os.environ.items() if not name.lower().endswith("_proxy")}


class CurlTest(ServerTest):
    def fetch(self, given, breaks, seconds=60):
        """Run curl with these options for one file; (exit status, whether the file is whole, requests)."""
        body = os.urandom(int(dict(given).get("--max-filesize", 300_000)))
        self.server.files["file"], self.server.breaks["file"], self.server.asked[:] = body, breaks, []
        words = []
        for name, value in given:
            if name in ("-o", "--output", "--proto", "--proto-redir"):  # the server here has no certificate
                continue
            words += [name] if value is None else [name, value]
        output = self.root / "output"
        output.unlink(missing_ok=True)
        # One second between the tries instead of five; curl takes the last of two.
        done = subprocess.run(["curl", *words, "--retry-delay", "1", "-o", str(output), f"{self.address}/file"],
                              env=self.env, capture_output=True, text=True, timeout=seconds)
        return done.returncode, output.exists() and output.read_bytes() == body, len(self.server.asked)

    def test_each_curl_of_ci_fetches_a_broken_file_again(self):
        sites = {}
        for name in sorted(reached()):
            if not name.endswith((".py", ".mjs", ".js")):
                for line, _ in shell_lines((ROOT / name).read_text(errors="replace")):
                    if re.search(r"\bcurl (?=-)", line) and not ON_THIS_MACHINE.search(line) \
                            and not any(key[:2] == ("curl", name) and key[2] in line for key in NO_REPEAT):
                        sites.setdefault(tuple(options(line)), name)
        self.assertGreaterEqual(len(sites), 6)
        for given, name in sites.items():
            with self.subTest(file=name, options=given):
                self.assertEqual(self.fetch(given, 1), (0, True, 2))
                # The control: without --retry-all-errors the same break is the end, as on 24 Dec 2026.
                status, whole, requests = self.fetch([pair for pair in given if pair[0] != "--retry-all-errors"], 1)
                self.assertIn(status, (18, 56))  # a partial file, or "Recv failure: Connection reset by peer"
                self.assertEqual((whole, requests), (False, 1))

    def engine_step(self, breaks, honest):
        """Run the step of cc2-repro-macos that fetches the container engine, with small files from this server."""
        step = (ROOT / CI).read_text().split("      - name: fetch and check the container engine\n", 1)[1]
        script = textwrap.dedent(re.match(r"(?:(?: {10}[^\n]*)?\n)*", step.split("        run: |\n", 1)[1])[0])
        archive = io.BytesIO()
        with tarfile.open(fileobj=archive, mode="w:gz") as tar:
            tar.addfile(tarfile.TarInfo("program"), io.BytesIO())
        names = dict(re.findall(r"(?m)^get (\S+) (https://\S+)$", script))
        self.assertEqual(set(names), {"colima", "lima.tar.gz", "docker.tgz", "disk.raw.gz"})
        # Enough bytes behind the archive's end that half of the answer is not the whole file.
        bodies = {name: archive.getvalue() if name.endswith(("tar.gz", "tgz")) else os.urandom(200_000) for name in names}
        for name, url in names.items():
            self.server.files[url.rsplit("/", 1)[-1]] = bodies[name]
            script = script.replace(url, f"{self.address}/{url.rsplit('/', 1)[-1]}")
        self.server.breaks.update({names[name].rsplit("/", 1)[-1]: count for name, count in breaks.items()})
        self.server.asked[:] = []
        if honest:
            script = re.sub(r"(?m)^([0-9a-f]{64}|[0-9a-f]{128})  (\S+)$", lambda match:
                            hashlib.new("sha256" if len(match[1]) == 64 else "sha512", bodies[match[2]]).hexdigest()
                            + "  " + match[2], script)
        self.assertEqual((script.count("--proto '=https'"), script.count("--retry-delay 5 ")), (1, 1))
        script = script.replace("--proto '=https'", "--proto '=http'").replace("--retry-delay 5 ", "--retry-delay 1 ")
        with tempfile.TemporaryDirectory(dir=self.root) as folder:
            path = Path(folder) / "path"
            done = subprocess.run(["bash", "-e", "-c", script], capture_output=True, text=True, timeout=60,
                                  env={**self.env, "RUNNER_TEMP": folder, "GITHUB_PATH": str(path)})
            return done, path.exists() and (Path(folder) / "bin/colima").exists(), len(self.server.asked)

    @unittest.skipUnless(shutil.which("shasum"), "this machine has no shasum")
    def test_the_container_engine_is_fetched_again_and_a_wrong_one_is_refused_at_once(self):
        done, ready, requests = self.engine_step({"disk.raw.gz": 2, "colima": 1}, honest=True)
        self.assertEqual((done.returncode, ready, requests), (0, True, 7), done.stderr)
        # Whole files with other bytes than the recorded ones: one request each, and nothing is used.
        done, ready, requests = self.engine_step({}, honest=False)
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual((ready, requests), (False, 4))
        self.assertIn("colima: FAILED", done.stdout)
        # Fetched again after a break, and still the wrong file.
        done, ready, requests = self.engine_step({"colima": 1}, honest=False)
        self.assertEqual((done.returncode != 0, ready, requests), (True, False, 5))


class ReleaseStepsTest(unittest.TestCase):
    """Two steps of release-package.yml run before anything is checked out, so they repeat by themselves."""
    def run_part(self, part, failures):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            # A failed answer has a text of its own, which must not come out.
            fake = f"""#!/bin/bash
                n=$(cat {folder}/asked 2>/dev/null || echo 0); echo $((n + 1)) > {folder}/asked
                if (( n < {failures} )); then echo '{{"message":"Bad gateway"}}'; echo "connection reset by peer" >&2; exit 1; fi
                echo good
                """
            for name, text in (("gh", fake), ("git", fake), ("sleep", "#!/bin/bash\n"), ("timeout", '#!/bin/bash\nshift; exec "$@"\n')):
                (root / name).write_text(textwrap.dedent(text))
                (root / name).chmod(0o700)
            done = subprocess.run(["bash", "-c", "set -euo pipefail\n" + part], capture_output=True, text=True, timeout=60,
                                  env={**os.environ, "PATH": folder + os.pathsep + os.environ["PATH"],
                                       "GITHUB_REPOSITORY": "a/b", "SOURCE_COMMIT": "c" * 40})
            return done.returncode, done.stdout, int((root / "asked").read_text())

    def test_the_release_steps_ask_again_and_then_give_up(self):
        text = (ROOT / ".github/workflows/release-package.yml").read_text()
        ask = textwrap.dedent(re.search(r"(?ms)^ {10}ask\(\) \{\n.*?^ {10}\}\n", text)[0])
        fetch = textwrap.dedent(re.search(r"(?ms)^ {10}for try in 1 2 3 4 5; do\n.*?^ {10}done\n", text)[0])
        for part, answer in ((ask + 'tree=$(ask path --jq .tree.sha)\necho "<$tree>"', "<good>\n"), (fetch + "echo '<checked>'", None)):
            for failures in (0, 2, 4):
                status, said, asked = self.run_part(part, failures)
                self.assertEqual((status, asked), (0, failures + 1))
                self.assertEqual(said if answer else said.splitlines()[-1], answer or "<checked>")
            status, said, asked = self.run_part(part, 5)
            self.assertEqual((status != 0, asked), (True, 5))
            self.assertNotIn("<", said)


class RepeatDownloadTest(ServerTest):
    # Each says its plan's next line and ends with its status; "hang" starts a program of its own and stays.
    FAKE = textwrap.dedent("""\
        import json, os, subprocess, sys, time
        folder, plan = sys.argv[1], json.loads(sys.argv[2])
        number = len(os.listdir(folder)) + 1
        open(os.path.join(folder, str(number)), "w").write(str(os.getpid()))
        said, status = plan[min(number, len(plan)) - 1]
        print(f"answer of try {number}", flush=True)
        print(said, file=sys.stderr, flush=True)
        if status == "hang":
            child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
            open(os.path.join(folder, str(number)), "w").write(f"{os.getpid()} {child.pid}")
            time.sleep(60)
        sys.exit(status)
        """)
    RESET = "fatal: unable to access 'https://github.com/a/b/': Recv failure: Connection reset by peer"

    # The script as it is, with shorter waits.
    HELPED = [sys.executable, "-I", "-c", f"import runpy, sys; m = runpy.run_path({str(HELPER)!r}); "
              "m['main'].__globals__.update(WAIT=0, STOPPING=2); sys.exit(m['main'](sys.argv[1:]))"]

    def command(self, plan, *arguments):
        self.tries = Path(tempfile.mkdtemp(dir=self.root))
        fake = self.root / "fake.py"
        fake.write_text(self.FAKE)
        return [*self.HELPED, *arguments, sys.executable, str(fake), str(self.tries), json.dumps(plan)]

    def run_plan(self, plan, *arguments):
        env = {name: value for name, value in self.env.items() if name != "GITHUB_ACTIONS"}
        done = subprocess.run(self.command(plan, *arguments), capture_output=True, text=True, timeout=60, env=env)
        return done, len(list(self.tries.iterdir()))

    def assert_ended(self, pids):
        """These programs are gone. The end of a killed one can need a moment."""
        until = time.monotonic() + 10
        for pid in map(int, pids):
            while time.monotonic() < until:
                state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
                if not state or state.startswith("Z"):
                    break
                time.sleep(0.05)
            else:
                self.fail(f"program {pid} still runs")

    def test_a_broken_connection_is_tried_again_and_only_the_good_answer_comes_out(self):
        done, tries = self.run_plan([(self.RESET, 128), (self.RESET, 128), ("done", 0)])
        self.assertEqual((done.returncode, tries, done.stdout), (0, 3, "answer of try 3\n"))
        self.assertIn("answer of try 1\n", done.stderr)
        self.assertIn("try 1 of 5 failed: " + self.RESET, done.stderr)

    def test_the_tries_are_counted_and_the_last_failure_is_the_result(self):
        done, tries = self.run_plan([(self.RESET, 128)])
        self.assertEqual((done.returncode, tries, done.stdout), (128, 5, ""))
        self.assertIn("gave up after 5 tries", done.stderr)

    def test_what_the_programs_say_about_a_broken_connection(self):
        for said in (self.RESET,
                     "error: RPC failed; curl 56 Recv failure: Connection reset by peer\nfatal: early EOF",
                     "fatal: the remote end hung up unexpectedly",
                     "fatal: unable to access 'https://github.com/a/b/': The requested URL returned error: 503",
                     "npm error code ECONNRESET\nnpm error network read ECONNRESET", "npm error code E503",
                     "npm error code ERR_SOCKET_TIMEOUT",
                     'Error response from daemon: Get "https://registry-1.docker.io/v2/": read tcp 10.1.0.4:5000->1.2.3.4:443: '
                     "read: connection reset by peer",
                     'failed to pull and unpack image "docker.io/library/rust@sha256:' + "4c" * 32 + '": failed to copy: '
                     "httpReadSeeker: failed open: unexpected EOF",
                     "error pulling image configuration: received unexpected HTTP status: 503 Service Unavailable",
                     "net/http: TLS handshake timeout", "toomanyrequests: You have reached your pull rate limit",
                     "curl: (56) Recv failure: Connection reset by peer\nError: Failed to download resource",
                     "curl: (22) The requested URL returned error: 504", "curl: (6) Could not resolve host: ghcr.io",
                     "error: could not download file from 'https://static.rust-lang.org/dist/channel-rust-1.91.0.toml.sha256' "
                     "to '/tmp/file': error decoding response body: request or response body error"):
            with self.subTest(said=said):
                done, tries = self.run_plan([(said, 1), ("done", 0)])
                self.assertEqual((done.returncode, tries), (0, 2), done.stderr)

    def test_a_wrong_file_is_refused_at_once(self):
        """Also when the same try speaks of a broken connection. The second try would have ended well."""
        for said in ("npm error code EINTEGRITY", "npm error sha512-" + "Ab1+" * 21 + " integrity checksum failed when using sha512",
                     'failed commit on ref "layer-sha256:' + "4c" * 32 + '": unexpected commit digest sha256:' + "4d" * 32,
                     "filesystem layer verification failed for digest sha256:" + "4c" * 32,
                     "Error: openssl@3: SHA-256 mismatch", "Error: Formula reports different checksum: " + "4c" * 32,
                     "fatal: pack is corrupted (SHA1 mismatch)", "error: hash mismatch " + "4c" * 20,
                     "error: checksum failed for 'https://static.rust-lang.org/dist/a.tar.xz', expected: 'a', calculated: 'b'",
                     "error: failed to verify the checksum of `left v1.0.0`", "Hash Sum mismatch"):
            for text in (said, self.RESET + "\n" + said, said + "\n" + self.RESET):
                with self.subTest(said=text):
                    done, tries = self.run_plan([(text, 7), ("done", 0)])
                    self.assertEqual((done.returncode, tries, done.stdout), (7, 1, ""), done.stderr)
                    self.assertIn("a file is not the expected one", done.stderr)
        done, tries = self.run_plan([(self.RESET, 1), ("npm error code EINTEGRITY", 1), ("done", 0)])
        self.assertEqual((done.returncode, tries), (1, 2))

    def test_any_other_failure_is_not_repeated(self):
        for said in ("npm error code ERESOLVE", "npm error 404 Not Found - GET https://registry.npmjs.org/left/-/connection-reset",
                     "fatal: couldn't find remote ref refs/tags/v2", "manifest unknown: manifest unknown", "",
                     "Error: No available formula with the name", "error: 1 warning about 503 files"):
            with self.subTest(said=said):
                done, tries = self.run_plan([(said, 3), ("done", 0)])
                self.assertEqual((done.returncode, tries, done.stdout), (3, 1, ""), done.stderr)
        done = subprocess.run([sys.executable, "-I", str(HELPER), str(self.root / "no-such-program")], capture_output=True)
        self.assertEqual(done.returncode, 127)
        for arguments in ([], ["--limit", "0", "true"], ["--total", "0", "true"], ["--limit", "5"]):
            self.assertEqual(subprocess.run([sys.executable, "-I", str(HELPER), *arguments], capture_output=True).returncode, 2)

    def test_a_try_that_stands_still_is_ended_with_all_it_started(self):
        done, tries = self.run_plan([("waiting", "hang"), ("done", 0)], "--limit", "2")
        self.assertEqual((done.returncode, tries, done.stdout), (0, 2, "answer of try 2\n"), done.stderr)
        self.assertIn("it did not end within 2 seconds", done.stderr)
        self.assert_ended((self.tries / "1").read_text().split())
        # All tries together have a limit too: the second one gets only what is left.
        begun = time.monotonic()
        done, tries = self.run_plan([("waiting", "hang")], "--limit", "2", "--total", "3")
        self.assertEqual((done.returncode, tries), (124, 2), done.stderr)
        self.assertLess(time.monotonic() - begun, 15)
        for number in ("1", "2"):
            self.assert_ended((self.tries / number).read_text().split())

    def test_ending_the_script_ends_its_command(self):
        for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            with self.subTest(signal=number):
                running = subprocess.Popen(self.command([("waiting", "hang")]), stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           env=self.env)
                try:
                    until = time.monotonic() + 30
                    while time.monotonic() < until:
                        written = [path.read_text().split() for path in self.tries.iterdir()]
                        if written and len(written[0]) == 2:
                            break
                        time.sleep(0.02)
                    running.send_signal(number)
                    running.communicate(timeout=30)
                finally:
                    if running.poll() is None:
                        running.kill()
                        running.communicate()
                self.assertEqual(running.returncode, 128 + number)
                self.assert_ended(written[0])

    def test_a_repeat_stands_on_the_page_of_the_run(self):
        command = self.command([(self.RESET, 1), ("done", 0)])
        done = subprocess.run(command, capture_output=True, text=True, env={**self.env, "GITHUB_ACTIONS": "true"}, timeout=60)
        self.assertEqual(done.returncode, 0)
        self.assertRegex(done.stderr, r"(?m)^::warning::repeat-download: .*: try 1 of 5 failed: fatal: ")

    def test_git_reads_a_broken_repository_again(self):
        """The real git, whose first request breaks."""
        def git(*arguments):
            subprocess.run(["git", "-c", "user.name=a", "-c", "user.email=a@example.invalid", *arguments], check=True,
                           capture_output=True, env=env)
        env = {name: value for name, value in self.env.items() if not name.startswith("GIT_")}
        env.update(HOME=str(self.root), GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
        origin, copy = self.root / "origin", self.root / "copy"
        git("init", "-q", str(origin))
        git("-C", str(origin), "commit", "-q", "--allow-empty", "-m", "one")
        git("-C", str(origin), "update-server-info")
        git("init", "-q", str(copy))
        commit = subprocess.run(["git", "-C", str(origin), "rev-parse", "HEAD"], check=True, capture_output=True, text=True,
                                env=env).stdout.strip()
        folder = origin / ".git"
        self.server.files.update({path.name: path.read_bytes() for path in folder.rglob("*") if path.is_file()})
        self.server.files.update({"HEAD": (folder / "HEAD").read_bytes(), "refs?service=git-upload-pack": (folder / "info/refs").read_bytes(), "packs": b"",
                                  "alternates": b"", "http-alternates": b""})
        fetch = ["git", "-C", str(copy), "fetch", "--quiet", self.address, "HEAD"]
        self.server.breaks["refs?service=git-upload-pack"] = 1
        alone = subprocess.run(fetch, capture_output=True, text=True, env=env, timeout=60)
        self.assertNotEqual(alone.returncode, 0, "git repeats by itself now")
        self.server.breaks["refs?service=git-upload-pack"] = 1
        repeated = subprocess.run([*self.HELPED, *fetch], capture_output=True, text=True, env=env, timeout=60)
        self.assertEqual(repeated.returncode, 0, repeated.stderr)
        git("-C", str(copy), "cat-file", "-e", commit)


if __name__ == "__main__":
    unittest.main()
