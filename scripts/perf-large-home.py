#!/usr/bin/env python3
"""Measure an installed release Home that holds a lot: many files, a long conversation, a full Inbox.

  V3_BIN=<folder with the release programs> V3_START=home scripts/perf-large-home.py --out large.json

It installs a clean Home, starts it as a person does, fills it, and then opens, searches, scrolls and saves in it with
a browser, --runs times. Every run is written down with the machine's load beside it. It has no limits and no verdict:
the counts of work that must not grow back are held by tests (listed_files_tests.rs, library-large-folder.test.mjs,
assistant-long-conversation.test.mjs).

--slow N   the page's processor is N times slower. On a Mac, Home's own programs then run on the slow cores as well,
           from the moment the folder is filled. On Linux start all of this with
           `systemd-run --user --scope -p CPUQuota=100%`.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(os.environ.get("V3_TREE") or Path(__file__).resolve().parents[1])
KINDS = (("jpg", 5), ("md", 3), ("pdf", 2))  # of ten files


def file_names(count):
    kinds = [kind for kind, share in KINDS for _ in range(share)]
    return [f"Item {number:05d}.{kinds[number % 10]}" for number in range(1, count + 1)]


def fill_folder(folder, count, size):
    """Files as another program leaves them. Home encrypts each one when it first reads it."""
    folder.mkdir(mode=0o700, parents=True)
    for number, name in enumerate(file_names(count)):
        body = number.to_bytes(8, "big") * (size // 8)
        descriptor = os.open(folder / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "wb") as file:
            file.write(body)


def conversation(messages):
    """One conversation with half of its messages from the person and half from the model, the last one named."""
    reply = ("Here is **what I found** in the notes, point by point.\n\n- The first point, with `code` in it\n"
             "- The second point\n\n| Name | Value |\n| --- | --- |\n| One | 1 |\n| Two | 2 |\n\n"
             "```js\nconst answer = 42;\nconsole.log(answer);\n```\n\nThat is all there is to say about this part. " * 2)
    rows = []
    for number in range(messages):
        rows.append({"role": "user", "text": f"Question {number}: what do the notes say about part {number}?"}
                    if number % 2 == 0 else {"role": "agent", "text": f"Answer {number}. {reply}"})
    rows[-1]["text"] += f"\n\nEnd of message {messages}"
    return {"v": 1, "activeSessionId": "large", "sessionMode": "chat", "projects": [], "usageTurns": [],
            "sessions": [{"id": "large", "title": "A long conversation", "mode": "chat", "group": "Today", "messages": rows}]}


def notices(count):
    now = int(time.time())
    return {"schema": "elastos.notifications/v1", "entries": [
        {"id": f"external-http-request:large-{number}", "source_app": "system", "kind": "external_http_request",
         "title": f"Request {number}", "body": f"Host {number}.example asks for access.",
         "action_ref": {"app": "system", "action_id": f"external-http-approve:large-{number}"},
         "created_at": now - number, "severity": "attention"} for number in range(count)]}


class Browser:
    def __init__(self, home, slow):
        self.log = (home.folder / "browser.log").open("ab")
        self.program = subprocess.Popen([os.environ["V3_NODE"], str(Path(__file__).with_name("perf-large-home.mjs")), str(slow)],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, text=True,
                                        env=dict(os.environ, HOME=os.environ["V3_REAL_HOME"]))

    def do(self, step, **rest):
        self.program.stdin.write(json.dumps({"step": step, **rest}) + "\n")
        self.program.stdin.flush()
        for line in self.program.stdout:
            if line.startswith('{"step":'):
                return json.loads(line)
        raise RuntimeError(f"the browser stopped at '{step}': see {self.log.name}")

    def close(self):
        self.program.stdin.close()
        try:
            self.program.wait(30)
        except subprocess.TimeoutExpired:
            self.program.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=10)
    parser.add_argument("--cold", type=int, default=3, help="runs that each begin with a new start of Home")
    parser.add_argument("--files", type=int, default=20_000)
    parser.add_argument("--file-bytes", type=int, default=64 * 1024)
    parser.add_argument("--messages", type=int, default=2_000)
    parser.add_argument("--notices", type=int, default=500)
    parser.add_argument("--slow", type=float, default=1)
    parser.add_argument("--only", default="library,assistant,inbox")
    args = parser.parse_args()
    parts = set(args.only.split(","))
    os.environ.setdefault("V3_REAL_HOME", os.environ["HOME"])
    sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))
    safe = Path(os.environ.get("RUNNER_TEMP") or Path.home() / ".cache") / "elastos-v3-acceptance"
    base = Path(os.environ["V3_WORK_ROOT"]) / "elastos-v3-acceptance" if os.environ.get("V3_WORK_ROOT") else safe
    for folder in (safe, base):
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="perf-large-", dir=base))
    os.environ.update(V3_SAFE=str(safe), V3_WORK=str(work), V3_TREE=str(ROOT))
    import run
    import v3home
    gate = v3home.script("perf-gate")
    gate.find_browser(run)
    pages, _ = gate.standard_parts(old_pages=True)
    if missing := parts - set(pages):
        raise SystemExit(f"{', '.join(sorted(missing))}: a sealed app without a page now, and this tool drives pages only. "
                         "Name the others with --only.")
    v3home.PAGES = tuple(pages)
    rows, folder = {}, work / "home"
    folder.mkdir(mode=0o700)
    receipt = {"files": args.files, "file_bytes": args.file_bytes, "messages": args.messages, "notices": args.notices,
               "slow_page": args.slow, "machine": f"{os.uname().sysname} {os.uname().machine}, {os.cpu_count()} cores",
               "program": run.digest(Path(os.environ["V3_BIN"]) / "elastos"), "rows": rows}

    def note(name, value, unit="ms"):
        rows.setdefault(name, {"unit": unit, "values": [], "load": []})
        rows[name]["values"].append(round(value, 1))
        rows[name]["load"].append(gate.load())

    def show():
        args.out.write_text(json.dumps(receipt, indent=1) + "\n")
        for name, row in rows.items():
            values = row["values"]
            digits = 1 if row["unit"] == "MB" else 0
            print(f"{name:31} median {statistics.median(values):10.{digits}f}  worst {max(values):10.{digits}f} {row['unit']:3}"
                  f"  runs {len(values):2}  load {min(row['load']):.0f}-{max(row['load']):.0f}", flush=True)

    turn, late = run.alone(safe, os.environ.get("V3_START", "gateway"))
    if late:
        raise SystemExit(late)
    home = browser = None
    try:
        home = v3home.Home(folder).install()
        home.start()
        receipt["start"] = home.way
        browser = Browser(home, args.slow)
        root = browser.do("signin", origin=home.origin, keys="Set passphrase")["root"]
        owned = home.data / root.removeprefix("localhost://")
        uri, names = f"{root}/Pictures/Large", file_names(args.files)
        renamed = 0

        def fresh(restart=False):
            """The person signs in again, after a new start of Home or not. Nothing in the page is left."""
            browser.do("signout")
            if restart:
                home.stop()
                home.start()
            return browser.do("signin", origin=home.origin, keys="Unlock Home" if restart else "")

        def slow_down():
            """Home and everything it runs, on the processor cores for work that may take its time."""
            if args.slow > 1 and sys.platform == "darwin":
                for pid in gate.family(home.process.pid):
                    subprocess.run(["taskpolicy", "-b", "-p", str(pid)], check=False)  # one may have ended

        def library(kind):
            nonlocal renamed
            # The first file goes to and fro between two names, so that the folder keeps its size.
            pair = names[0], "Item 00000 renamed.jpg"
            before, after = pair if renamed % 2 == 0 else pair[::-1]
            seen = browser.do("library", uri=uri, last=names[-1], count=args.files, rename={"from": before, "to": after})
            renamed += 1
            for name in ("first", "end"):
                note(f"library {kind} {name}", seen[name])
            for name in ("open_pause", "search_all", "search_one", "search_clear", "saved", "shown", "place"):
                note(f"library {name}", seen[name])
            note("library sent", seen["bytes"] / 1e6, "MB")
            note("library page parts", seen["nodes"], "")
            note("library requests", seen["requests"], "")

        if "library" in parts:
            fill_folder(owned / "Pictures/Large", args.files, args.file_bytes)
            began = time.monotonic()
            first = browser.do("call", target="library", path="/api/provider/object/list", data={"uri": uri})
            note("library list, files from outside", (time.monotonic() - began) * 1000)
            receipt["list_bytes"] = first["bytes"]
            show()
            for _ in range(args.cold):
                fresh(restart=True)
                library("after a start")
                show()
            slow_down()
            for _ in range(args.runs):
                fresh()
                library("again")
                for name, op, data in (("the folder", "list", {"uri": uri}), ("an empty folder", "list", {"uri": f"{root}/Videos"}),
                                       ("one file", "stat", {"uri": f"{uri}/{names[1]}"}), ("the places", "roots", {}),
                                       ("the last changes", "events", {"limit": 256})):
                    asked = browser.do("call", target="library", path=f"/api/provider/object/{op}", data=data)
                    note(f"library asks for {name}", asked["ms"])
                note("Home's memory", gate.home_memory(home.process.pid)["total"] / 1e6, "MB")
                show()
            time.sleep(60)  # nobody asks for anything meanwhile
            held = gate.home_memory(home.process.pid)
            note("Home's memory a minute later", held["total"] / 1e6, "MB")
            receipt["memory"] = [f"{row['program']} {row['bytes'] / 1e6:.0f} MB" for row in held["programs"][:4]]
            show()
        slow_down()
        if "assistant" in parts:
            data = {"schema": "elastos.assistant.workspace/v2", "document": conversation(args.messages)}
            path = "/api/apps/assistant/workspace-v2"
            # A new workspace is adopted with the digest of the empty old one that Home names.
            old = browser.do("read", target="assistant", path=path)["json"]
            browser.do("call", target="assistant", path=path, method="PUT",
                       data=dict(data, if_revision=old["revision"], migration_revision=old.get("migration_revision")))
            for _ in range(args.runs):
                fresh()
                seen = browser.do("assistant", last=f"End of message {args.messages}")
                for name in ("open", "pause", "save", "save_pause"):
                    note(f"assistant {name}", seen[name])
                note("assistant loaded", seen["loaded"] / 1e6, "MB")
                note("assistant sent for one save", seen["save_bytes"] / 1e6, "MB")
                note("assistant saves after opening", seen["open_saves"], "")
                show()
        if "inbox" in parts:
            store = home.data / "Local/Shared/System/Notifications"
            store.mkdir(parents=True, exist_ok=True)
            (store / "notifications.json").write_text(json.dumps(notices(args.notices)))
            for _ in range(args.runs):
                fresh()
                seen = browser.do("inbox", count=args.notices)
                note("inbox open", seen["open"])
                note("inbox pause", seen["pause"])
                show()
    except Exception:
        for log in (folder / "browser.log", folder / "home.log"):
            if log.is_file():
                print(f"--- {log.name}\n{log.read_text(errors='replace')[-3000:]}", file=sys.stderr)
        raise
    finally:
        if browser:
            browser.close()
        if home:
            home.stop()
        if turn:
            turn.close()
        if os.environ.get("LARGE_KEEP") != "1":
            shutil.rmtree(folder, ignore_errors=True)
            run.clear(work, base)


if __name__ == "__main__":
    main()
