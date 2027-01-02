#!/usr/bin/env python3
"""Watch an installed Home on Linux and compare what it uses with the written list.

The list is elastos/crates/elastos-fixed-host/calls.txt (system calls) and files.txt (places on the disk). A Home that
is started with ELASTOS_FIXED_HOST=1 gets only what is on it.

  fixed-host-watch.py check [ARGUMENTS]
        run scripts/v3-installed-binary-acceptance.sh with these arguments, watch every Home that it starts, and
        compare. Exit 1 when a Home used a call or a place that is not on the list. With V3_START=home the tests put a
        shell script in the place of kubo, and this names the shell: Home itself starts none.
  fixed-host-watch.py watch [--every] OUT -- elastos gateway --addr ...
        start the program and note what it uses, for it and for all that it starts. The program keeps its process
        number, its output and its exit code. OUT is a new file, written when all ended. Linux passes over the calls
        that are on the list and name no file, so Home stays quick. --every notes those too, and Home is slow.
  fixed-host-watch.py compare [--spare] OUT...
        exit 1 when one of these notes holds a call or a place that is not on the list, and name it.
        --spare: also exit 1 when the list has a call that no note holds. It needs notes made with --every.
  fixed-host-watch.py show OUT...
        what the notes hold, as a table: the call, how often, and which programs made it.

Needs strace, on Linux. Standard library only.
"""
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

LISTS = Path(__file__).resolve().parent.parent / "elastos/crates/elastos-fixed-host"
LINE = re.compile(r"^(\d+) +(.*)$")
CALL = re.compile(r"^([a-z_][a-z0-9_]*)\((.*)$")
RESUMED = re.compile(r"^<\.\.\. ([a-z_0-9]+) resumed>(.*)$")
MADE = re.compile(r"= (\d+)\s*$")
OPENED = re.compile(r"= (\d+)<([^>]*)>\s*$")
REFUSED = re.compile(r"= -1 (?:EACCES|ENOSYS) ")
NOTHING_THERE = re.compile(r"= -1 (?:ENOENT|ENOTDIR|ELOOP) ")
HELD = re.compile(r"^/proc/(?:self|\d+)/fd/(\d+)$")
# A folder that a path is relative to, then the path: 5</the/folder>, "name". AT_FDCWD shows the folder the same way.
AT = re.compile(r'^(?:AT_FDCWD|-?\d+)<([^>]*)>, "((?:[^"\\]|\\.)*)"(.*)$')
PLAIN = re.compile(r'^"((?:[^"\\]|\\.)*)"(.*)$')
MADE_BY = ("clone", "clone3", "fork", "vfork")
OPENS = {"open", "openat", "openat2", "creat"}
CHANGES = {"unlink", "unlinkat", "mkdir", "mkdirat", "rmdir", "rename", "renameat", "renameat2", "link", "linkat",
           "symlink", "symlinkat", "truncate", "mknod", "mknodat"}
# What this program reads the words of. All other calls are only names to it.
READ = {"execve", "execveat", "socket", "prctl", "ioctl", "fcntl", "dup", "dup2", "dup3", *MADE_BY, *OPENS, *CHANGES}
DATA = re.compile(r"^.*?/\.local/share/elastos(?=/|$)")


class Program:
    """One program of one process. A new process is the same program as its starter until it starts another one, and
    its first calls may come before Linux tells the starter its number."""

    def __init__(self, name=None):
        self.name, self.like = name, None

    def word(self):
        one, seen = self, set()
        while one.name is None and one.like and id(one) not in seen:
            seen.add(id(one))
            one = one.like
        return one.name or "?"


class Notes:
    """What strace said, as sets. Reads the lines while the program runs; keeps no line."""

    def __init__(self):
        self.program, self.first, self.half, self.held = {}, {}, {}, {}
        self.calls, self.files, self.kinds, self.unnamed = {}, {}, {}, {}
        self.own = None  # the file of Home's program: the first one that starts

    def who(self, pid):
        if pid not in self.program:
            self.program[pid] = self.first[pid] = Program()
        return self.program[pid]

    def place(self, how, path, pid):
        path = tidy(path)
        path = "{program}" if path == self.own and not path.startswith("{data}/") else path
        self.files.setdefault(how, {}).setdefault(path, set()).add(self.who(pid))

    def line(self, text):
        found = LINE.match(text)
        if not found:
            return
        pid, rest = int(found[1]), found[2]
        again = RESUMED.match(rest)
        if again:
            call, rest = again[1], self.half.pop(pid, ("", ""))[1] + again[2]
        else:
            one = CALL.match(rest)
            if not one:
                return  # "+++ exited with 0 +++"
            call, rest = one[1], one[2]
            self.who(pid)
            if rest.endswith("<unfinished ...>"):
                self.half[pid] = call, rest[: -len("<unfinished ...>")]
                return
        self.done(pid, call, rest)

    def used(self, pid, call):
        row = self.calls.setdefault(call, {"times": 0, "programs": set()})
        row["times"] += 1
        row["programs"].add(self.who(pid))

    def done(self, pid, call, rest):
        if REFUSED.search(rest) and call not in READ - set(MADE_BY):
            return  # a helper's own, shorter list said no, and the helper lives with that
        opened = OPENED.search(rest)
        if opened:
            self.held.setdefault(pid, {})[int(opened[1])] = opened[2]
        if call in MADE_BY:
            made = MADE.search(rest)
            if made and int(made[1]):
                child, held = int(made[1]), self.held.setdefault(pid, {})
                # A thread has the open files of its starter. A process has a copy of them.
                self.held[child] = held if "CLONE_FILES" in rest else {**held, **self.held.get(child, {})}
                if child in self.first:
                    self.first[child].like = self.who(pid)
                else:
                    self.program[child] = self.who(pid)
                if child in self.unnamed:  # it has already started a file that its starter held open
                    number, program = self.unnamed.pop(child)
                    path = held.get(number, f"/proc/self/fd/{number}")
                    program.name = os.path.basename(path)
                    self.files.setdefault("run", {}).setdefault(tidy(path), set()).add(program)
            return self.used(pid, call)
        path = first_path(rest)
        if call in ("execve", "execveat"):
            path = self.behind(pid, path or first_folder(rest))
            if re.search(r"= 0\s*$", rest):
                before, now = self.who(pid), Program(path and os.path.basename(path))
                now.like = before
                self.own = self.own or path and tidy(path)
                self.program[pid] = now
                held = HELD.match(path or "")
                if held and pid in self.first:
                    self.unnamed[pid], path, now.name = (int(held[1]), now), None, None
        self.used(pid, call)  # a start counts for the program that it starts
        if call in ("execve", "execveat"):
            how = "run"
        elif call in OPENS:
            writes = re.search(r"O_WRONLY|O_RDWR|O_CREAT|O_TRUNC|O_APPEND|O_TMPFILE", rest)
            how = "write" if writes or call == "creat" else "names" if "O_DIRECTORY" in rest or path == "/" else "read"
            if "O_PATH" in rest:
                return  # Linux only looks for the name; whoever then uses it is asked again
        elif call in CHANGES:
            how = "write"
        else:
            if call in ("socket", "prctl", "ioctl"):
                word = rest.split(",")[1 if call == "ioctl" else 0].strip(" )")
                self.kinds.setdefault(call, set()).add(word.split(" ")[0])
            return
        if path and not NOTHING_THERE.search(rest):
            self.place(how, path, pid)

    def behind(self, pid, path):
        """The file that is started. Home often starts one that it holds open, and sometimes itself: then None."""
        held = HELD.match(path or "")
        path = self.held.get(pid, {}).get(int(held[1]), path) if held else path
        return None if path == "/proc/self/exe" else path

    def save(self, out, passed):
        for pid, (call, _) in self.half.items():  # the program ended in the middle of it
            self.used(pid, call)
        value = {
            "passed": passed,
            "calls": {name: {"times": row["times"], "programs": words(row["programs"])}
                      for name, row in sorted(self.calls.items())},
            "files": {how: {path: words(who) for path, who in sorted(rows.items())}
                      for how, rows in sorted(self.files.items())},
            "kinds": {name: sorted(words) for name, words in sorted(self.kinds.items())},
        }
        part = out.with_name(out.name + ".part")
        part.write_text(json.dumps(value, indent=1) + "\n")
        part.rename(out)


def words(programs):
    return sorted({one.word() for one in programs})


def first_folder(rest):
    """The open file itself, for a call that names no path beside it."""
    found = AT.match(rest)
    return found and found[1]


def first_path(rest):
    """The file that a call names, whole. None when it names none, for example a call on an open file only."""
    found = AT.match(rest)
    if found:
        folder, name = found[1], found[2]
        return os.path.normpath(os.path.join(folder, name)) if name else None
    found = PLAIN.match(rest)
    return os.path.normpath(found[1]) if found and found[1] else None


def tidy(path):
    """The same word for the same place on every computer and in every run. This program has the settings of the one that
    it watches, so it knows the folder for temporary files."""
    path = DATA.sub("{data}", path)
    temporary = os.path.normpath(os.environ.get("TMPDIR") or "/tmp")
    if path == temporary or path.startswith(temporary + "/"):
        path = "{tmp}" + path[len(temporary):]
    path = re.sub(r"^/proc/\d+(?=/|$)", "/proc/<number>", path)
    path = re.sub(r"(?<=/task/)\d+", "<number>", path)
    return re.sub(r"(?<=/fd/)\d+", "<number>", path)


def read_calls():
    """The names on the list."""
    return {row.split()[0] for row in (LISTS / "calls.txt").read_text().splitlines()
            if row.strip() and not row.startswith("#")}


def read_places():
    """[(how, place)] of the list, for example ("write", "{data}")."""
    rows = [row.split("#")[0].split() for row in (LISTS / "files.txt").read_text().splitlines()]
    return [(row[0], row[1]) for row in rows if row]


# "without" is a place that Home asks for and does without: Linux refuses it, and that is no surprise.
MAY = {"names": {"names", "read", "run", "write", "own", "without"}, "read": {"read", "run", "write", "own", "without"},
       "run": {"run", "own", "without"}, "write": {"write", "own", "without"}}


def allowed(how, path, places):
    """The row that lets Home use this place in this way: its first word. None when there is none."""
    for kind, place in places:
        if kind in MAY[how] and (place == "/" or path == place or path.startswith(place.rstrip("/") + "/")):
            return kind
    return None


def compare(outs, spare=False):
    calls, places, wrong, used = read_calls(), read_places(), [], set()
    for out in outs:
        notes = json.loads(Path(out).read_text())
        if spare and notes["passed"]:
            raise SystemExit(f"{out} does not hold every call; watch with --every")
        used |= set(notes["calls"]) | set(notes["passed"])
        # A program that Home does without never runs in a bound Home, so what it needs is no need of Home.
        never = {name for path, who in notes["files"].get("run", {}).items() for name in who
                 if allowed("run", path, places) == "without"}
        for name, row in notes["calls"].items():
            if name not in calls and set(row["programs"]) - never:
                wrong.append(f"{name}: a system call that is not on the list ({', '.join(row['programs'])}; {out})")
        for how, rows in notes["files"].items():
            for path, who in rows.items():
                if set(who) - never and not allowed(how, path, places):
                    what = "see the names in" if how == "names" else how
                    wrong.append(f"{path}: Home may not {what} this place ({', '.join(who)}; {out})")
    extra = sorted(calls - used)
    for line in sorted(set(wrong)):
        print("NOT ON THE LIST  " + line)
    if spare:
        print(f"on the list and not seen in these notes: {' '.join(extra) or '-'}")
    print(f"{len(outs)} notes of a Home, {len(calls)} calls on the list; {len(set(wrong))} things are not on the list")
    return 1 if wrong or (spare and extra) else 0


def show(outs):
    calls, files, kinds = {}, {}, {}
    for out in outs:
        notes = json.loads(Path(out).read_text())
        for name, row in notes["calls"].items():
            one = calls.setdefault(name, [0, set()])
            one[0] += row["times"]
            one[1] |= set(row["programs"])
        for how, rows in notes["files"].items():
            for path, who in rows.items():
                files.setdefault((how, path), set()).update(who)
        for name, words in notes["kinds"].items():
            kinds.setdefault(name, set()).update(words)
    for name, (times, who) in sorted(calls.items()):
        print(f"{name:24} {times:10}  {' '.join(sorted(who))}")
    for (how, path), who in sorted(files.items()):
        print(f"{how:6} {path}  {' '.join(sorted(who))}")
    for name, words in sorted(kinds.items()):
        print(f"{name}: {' '.join(sorted(words))}")
    return 0


def watch(out, command, every):
    """Become strace, which starts the program under its own process number and notes beside it (-DDD)."""
    out = Path(out).absolute()
    if out.exists():
        raise SystemExit(f"{out} is already there")
    passed = [] if every else sorted(read_calls() - READ)
    note = f"exec {quote(sys.executable)} -I {quote(os.path.abspath(__file__))} note {quote(str(out))} {' '.join(passed)}"
    # "?" is for a name that this machine does not have.
    quick = ["--seccomp-bpf", "-e", "trace=!" + ",".join("?" + name for name in passed)] if passed else []
    os.execvp("strace", ["strace", "-DDD", "-f", "-qq", "-y", "-s", "0", "-e", "signal=none", *quick, "-o", "|" + note,
                         "--", *command])


def check(arguments):
    """The test that turns red when Home needs more than the list has."""
    if os.environ.get("ELASTOS_FIXED_HOST", "0") not in ("", "0"):
        print("no answer: a Home that is bound to the list cannot show what else it needs; unset ELASTOS_FIXED_HOST")
        return 2
    if "--tree" in arguments:
        print("no answer: another tree has another list; run the check of that tree")
        return 2
    runner = Path(__file__).resolve().parent / "v3-installed-binary-acceptance.sh"
    with tempfile.TemporaryDirectory() as folder:
        done = subprocess.run([str(runner), *arguments], env=dict(os.environ, V3_WATCH=folder))
        outs = sorted(str(path) for path in Path(folder).glob("*.json"))
        if done.returncode or not outs:
            print(f"no answer: the paths ended with {done.returncode} and left {len(outs)} notes")
            return 2
        return compare(outs)


def quote(word):
    return "'" + word.replace("'", "'\\''") + "'"


def note(out, passed):
    os.setsid()  # whoever ends the watched program with its whole group must not end this one: it writes last
    notes = Notes()
    for text in sys.stdin.buffer:
        notes.line(text.decode(errors="replace").rstrip("\n"))
    notes.save(Path(out), passed)
    return 0


def main(words):
    if words[:1] == ["check"]:
        return check(words[1:])
    every = words[:2] == ["watch", "--every"]
    rest = words[2:] if every else words[1:]
    if words[:1] == ["watch"] and len(rest) >= 3 and rest[1] == "--":
        return watch(rest[0], rest[2:], every)
    if len(words) >= 2 and words[0] == "note":
        return note(words[1], words[2:])
    if len(words) >= 2 and words[0] == "compare":
        outs = [word for word in words[1:] if word != "--spare"]
        if outs:
            return compare(outs, "--spare" in words)
    if len(words) >= 2 and words[0] == "show":
        return show(words[1:])
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
