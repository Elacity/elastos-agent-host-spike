#!/usr/bin/env python3
"""Hold the app interfaces to what earlier releases froze. It needs no compile.

An app that a person bought runs unchanged on every later Home. So the interface
packages and the limits that a release froze stay as they are. A change is a
new package beside the old one, and a limit may only rise.

  lasting-check.py                         check this folder; exit 1 when an app would break
  lasting-check.py --beside elastos:ui@0.2 move the change you made to a frozen package into a
                                           new version beside it, and put the frozen file back
  --root DIR                               another folder than this repository

The frozen state is in elastos/goods/<release>/: shelf.json, the interface files
and real apps. `cargo test -p elastos-lasting` runs those apps. docs/LASTING_GOODS.md
says why.
"""
import argparse
import ast
import difflib
import hashlib
import json
import re
import sys
from pathlib import Path

GOODS = "elastos/goods"
PINS = "elastos/crates/elastos-common/src/wit_pins.rs"
WORKER = "elastos/crates/elastos-compute/src/providers/component/worker.rs"
ENGINE = "elastos/crates/elastos-compute/src/providers/component.rs"
FRAME, PICTURE = ("elastos/crates/elastos-frame-rules/src/" + name for name in ("lib.rs", "picture.rs"))
RECORD = "elastos/crates/elastos-module-record/src/lib.rs"
PIPE = "elastos/crates/elastos-common/src/worker_load/app.rs"
PROVIDERS = "elastos/crates/elastos-compute/src/providers/"
# Where each limit of shelf.json stands in the sources.
LIMITS = {
    FRAME: "MAX_BUTTONS MAX_ACTION_BYTES MAX_BLOCKS MAX_SPANS MAX_ITEMS MAX_DEPTH MAX_TEXT_BYTES MAX_DOCUMENT_BYTES "
           "MAX_ANSWER_BYTES MAX_PICTURE_BYTES MAX_QUOTE_PARAGRAPHS MAX_ROWS MAX_COLUMNS MAX_OPTIONS",
    PICTURE: "MAX_PICTURE_SIDE",
    RECORD: "MAX_DEPENDENCIES MAX_DEPENDENCY_BYTES MAX_DEPENDENCIES_BYTES",
    PIPE: "MAX_CALLS MAX_MESSAGE",
    ENGINE: "COMPONENT_MAX_BYTES V2_INVOKE_BODY_MAX V2_RANDOM_MAX_BYTES V2_MESSAGING_BODY_MAX V2_MESSAGING_ATTACHMENTS_MAX "
            "V2_MESSAGING_ATTACHMENT_BYTES_MAX",
    PROVIDERS + "fuel_bucket.rs": "V2_BUCKET_CAPACITY V2_GUEST_MEMORY",
    PROVIDERS + "module_instantiate.rs": "MAX_CHILD_INPUT_BYTES MAX_CHILD_OUTPUT_BYTES",
    PROVIDERS + "bus2_ui.rs": "MAX_HELD_GRANTS",
}
LIMIT_FILES = {name: file for file, names in LIMITS.items() for name in names.split()}
PACKAGE = re.compile(r"^package\s+([a-z:-]+)@(\d+)\.(\d+)\.(\d+)\s*;", re.M)


class Unreadable(Exception):
    """Something this tool does not understand. It never passes over it."""


def digest(data):
    return hashlib.sha256(data).hexdigest()


def frozen_copy(shelf, name):
    """The file of `elastos:ui@0.2` on a shelf is wit/ui-0.2.wit."""
    return shelf / "wit" / (name.removeprefix("elastos:").replace("@", "-") + ".wit")


def pinned_files(root):
    """Each package this version offers, and its file, as wit_pins.rs pairs them."""
    source = root / PINS
    table = source.read_text(encoding="utf-8").split("#[cfg(test)]")[0]
    # A name stands in the table itself or in a constant of the same file.
    named = dict(re.findall(r'^(?:pub(?:\([^)]*\))? )?const (\w+): &str = "([^"]+)";$', table, re.M))
    names = [text or named.get(name) for text, name in re.findall(r'^\s*pin_id: (?:"([^"]+)"|(\w+)),$', table, re.M)]
    if None in names:
        raise Unreadable(f"{PINS}: a package has a name that this file does not say")
    # The shelf was made with a test version. Until it is made again, at the freeze of the agreed files, what it holds
    # is measured against the earlier files, which this version still offers beside them.
    files = [min(found, key=lambda file: "/packages-earlier/" not in file) for found in (
        re.findall(r'^\s*wit_bytes: include_bytes!\("([^"]+)"\),$', part, re.M) for part in re.split(r'^\s*pin_id: ', table, flags=re.M)[1:]) if found]
    if len(names) != len(files) or not names:
        raise Unreadable(f"{PINS}: {len(names)} package names and {len(files)} files")
    return {name: (source.parent / file).resolve() for name, file in zip(names, files)}


def linked_interfaces(root):
    text = (root / WORKER).read_text(encoding="utf-8")
    found = re.search(r"pub const LINKED_INTERFACES: &\[&str\] = &\[(.*?)\];", text, re.S)
    if not found:
        raise Unreadable(f"{WORKER}: LINKED_INTERFACES is not there")
    return set(re.findall(r'"([^"]+)"', found.group(1)))


def value(expression):
    """A number, or numbers joined by * and +. Nothing else is a limit."""
    def walk(node):
        if isinstance(node, ast.Constant) and type(node.value) is int:
            return node.value
        if isinstance(node, ast.BinOp) and isinstance(node.op, (ast.Mult, ast.Add)):
            left, right = walk(node.left), walk(node.right)
            return left * right if isinstance(node.op, ast.Mult) else left + right
        raise Unreadable(f"{expression!r} is no plain number")
    try:
        return walk(ast.parse(expression, mode="eval").body)
    except SyntaxError as error:
        raise Unreadable(f"{expression!r} is no plain number") from error


def limit(root, name):
    if name not in LIMIT_FILES:
        raise Unreadable(f"nobody told this tool where the limit {name} stands. Add it to LIMITS")
    text = (root / LIMIT_FILES[name]).read_text(encoding="utf-8")
    found = re.findall(rf"^\s*(?:pub(?:\([a-z]+\))? )?const {name}: \w+ = ([^;]+);", text, re.M)
    if len(found) != 1:
        raise Unreadable(f"{LIMIT_FILES[name]}: the limit {name} stands there {len(found)} times")
    return value(found[0])


def pieces(body):
    """Split at the commas that stand in no brackets."""
    depth, start, out = 0, 0, []
    for place, letter in enumerate(body):
        depth += (letter in "(<{") - (letter in ")}" or letter == ">" and body[place - 1] != "-")
        if letter == "," and depth == 0:
            out.append(body[start:place])
            start = place + 1
    return [piece.strip() for piece in [*out, body[start:]] if piece.strip()]


def words_of(text):
    """Every function, type, field and case of a WIT file with what it says."""
    text = re.sub(r"//[^\n]*", "", text)
    text = re.sub(r"\s+", " ", text)
    said, place = {}, 0
    for block in re.finditer(r"\b(interface|world) ([a-z0-9-]+) \{", text):
        if block.start() < place:
            continue
        depth, place = 1, block.end()
        while depth and place < len(text):
            depth += (text[place] == "{") - (text[place] == "}")
            place += 1
        body, where = text[block.end():place - 1].strip(), block.group(2)
        while body:
            typed = re.match(r"(record|variant|enum|flags) %?([a-z0-9-]+) \{(.*?)\} ?", body)
            other = re.match(r"([^;]*);\s*", body)
            if typed:
                kind, name, inside = typed.groups()
                said[f"{where}.{name}"] = kind
                for part in pieces(inside):
                    field = re.match(r"%?([a-z0-9-]+)", part)
                    if not field:
                        raise Unreadable(f"{where}.{name}: {part}")
                    said[f"{where}.{name}.{field.group(1)}"] = part
                body = body[typed.end():]
            elif other:
                line = other.group(1).strip()
                named = re.match(r"(?:type )?%?([a-z0-9-]+)\s*[:=]", line)
                key = named.group(1) if named and not line.startswith(("use ", "import ", "export ")) else line
                said[f"{where}.{key}"] = line
                body = body[other.end():]
            else:
                raise Unreadable(f"{where}: {body[:60]}")
    return said


def told(name, old, new):
    """What is different, one line for each word of the interface."""
    before, after = words_of(old), words_of(new)
    lines = [f"    gone:    {word}  ({before[word]})" for word in before if word not in after]
    lines += [f"    new:     {word}  ({after[word]})" for word in after if word not in before]
    for word in before:
        if word in after and before[word] != after[word]:
            lines += [f"    changed: {word}", f"        was: {before[word]}", f"        now: {after[word]}"]
    touched = {word.split(".")[1] for word in before.keys() | after.keys() if before.get(word) != after.get(word)}
    if not lines:
        # An app names the file by its digest, so a comment counts as well.
        diff = difflib.unified_diff(old.splitlines(), new.splitlines(), "frozen", "now", lineterm="", n=0)
        lines = ["    only words that no program reads, such as a comment:"] + ["    " + line for line in list(diff)[2:12]]
    return lines, touched


def next_version(root, name):
    package, version = name.split("@")
    major, minor = (int(number) for number in version.split("."))
    while True:
        minor += 1
        folder = root / "elastos/wit/packages" / f"{package.removeprefix('elastos:')}-{major}.{minor}"
        if not folder.exists():
            return package, f"{major}.{minor}", folder


def advice(root, name):
    package, version, folder = next_version(root, name)
    return [f"    1. python3 scripts/lasting-check.py --beside {name}",
            f"       It writes your change to {folder.relative_to(root)}/package.wit and puts the frozen file back.",
            f"    2. Add {package}@{version} beside {name}, and take nothing away: PINNED_WIT_PACKAGES in {PINS},",
            f"       `prepare` in {ENGINE} and LINKED_INTERFACES in {WORKER}.",
            "    3. cargo test -p elastos-lasting"]


def check(root):
    """Everything in which this folder does not keep what a release froze, and a line about what holds."""
    faults, kept, frozen = [], [], set()
    shelves = sorted((root / GOODS).glob("*/shelf.json"))
    if not shelves:
        raise Unreadable(f"no shelf in {GOODS}")
    offered, linked = pinned_files(root), linked_interfaces(root)
    for index in shelves:
        shelf, state = index.parent, json.loads(index.read_text(encoding="utf-8"))
        release, goods = state["made_with"], state["goods"]
        names = {}
        for name, good in goods.items():
            manifest = json.loads((shelf / name / "bundle/capsule.json").read_text(encoding="utf-8"))
            for used in manifest["wit_interfaces"]:
                names.setdefault(used, []).append(name)
        packages = state["interfaces"] | state.get("promised", {})
        for name, wanted in packages.items():
            frozen.add(name)
            old, file = frozen_copy(shelf, name).read_bytes(), offered.get(name)
            if digest(old) != wanted:
                faults.append(f"{frozen_copy(shelf, name).relative_to(root)} is not the file that shelf.json names.")
                continue
            now = file.read_bytes() if file and file.is_file() else None
            if now == old:
                continue
            users = [goods[good]["title"] for good in names.get(name, [])]
            stops = f"  These apps on the shelf would stop: {', '.join(users)}." if users else "  No app on the shelf names it, but apps of other people may."
            if now is None:
                faults.append("\n".join([f"{name} was frozen with ElastOS {release}, and this folder no longer offers it.", stops,
                                         f"  Put it back: {frozen_copy(shelf, name).relative_to(root)}"]))
                continue
            lines, touched = told(name, old.decode(), now.decode())
            # `elastos:ui/ui@0.2.0#present` belongs to elastos:ui@0.2.
            package, version = name.split("@")
            callers = {}
            for good in goods.values():
                for call in good["calls"]:
                    interface, word = call.split("#")
                    where, number = interface.split("@")
                    if where.split("/")[0] == package and f"{number}.".startswith(f"{version}."):
                        callers.setdefault(word, []).append(good["title"])
            uses = [f"    {word} is called by {', '.join(sorted(set(callers[word])))}" for word in sorted(touched & callers.keys())]
            faults.append("\n".join([
                f"{name} was frozen with ElastOS {release}, and this folder changes it:", *lines, "",
                "  An addition breaks apps as well: an app holds the whole list it was built with, and Home",
                "  gives an app only the very file it names.", stops, *uses, "",
                "  Do this instead:", *advice(root, name)]))
        for good in goods.values():
            for call in good["calls"]:
                if call.split("#")[0] not in linked:
                    faults.append(f"{good['title']} calls {call}, and LINKED_INTERFACES in {WORKER} no longer names it.")
        for name, least in state["limits"].items():
            now = limit(root, name)
            if now < least:
                faults.append(f"{name} in {LIMIT_FILES[name]} fell from {least} to {now}.\n  An app that ElastOS {release} "
                              "ran may need all of it. A limit may rise and never fall.")
        for name, good in goods.items():
            tape = shelf / name / "tape.jsonl"
            if not tape.is_file() or digest(tape.read_bytes()) != good["tape_sha256"]:
                faults.append(f"{tape.relative_to(root)} is not the tape that was made with ElastOS {release}.\n"
                              "  A tape is never made again: when an app no longer says the same, this version is at fault.")
        kept.append(f"ElastOS {release}: {len(packages)} packages, "
                    f"{len(state['limits'])} limits and {len(goods)} apps are as they were.")
    beside = [f"{name} is new beside them and not frozen yet." for name in offered if name not in frozen]
    return faults, kept + beside


def beside(root, name):
    offered = pinned_files(root)
    copies = [frozen_copy(index.parent, name) for index in sorted((root / GOODS).glob("*/shelf.json"))]
    copies = [copy for copy in copies if copy.is_file()]
    if name not in offered or not copies:
        raise Unreadable(f"{name} is no frozen package that can get a new version")
    file, old = offered[name], copies[0].read_bytes()
    now = file.read_bytes()
    if now == old:
        raise Unreadable(f"{name} is unchanged. Change {file.relative_to(root)} first, then run this again")
    _, version, folder = next_version(root, name)
    text, count = PACKAGE.subn(lambda found: f"package {found.group(1)}@{version}.0;", now.decode(), count=1)
    if count != 1:
        raise Unreadable(f"{file.relative_to(root)} has no package line")
    # The new file first: when this stops in the middle, the change is not lost.
    folder.mkdir()
    (folder / "package.wit").write_bytes(text.encode())
    file.write_bytes(old)
    return f"Your change is now {(folder / 'package.wit').relative_to(root)}, and {name} is as it was."


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--beside", metavar="PACKAGE")
    options = parser.parse_args()
    root = options.root.resolve()
    try:
        if options.beside:
            print(beside(root, options.beside))
            return 0
        faults, kept = check(root)
    except (Unreadable, OSError, KeyError, ValueError) as error:
        print(f"lasting-check: cannot tell: {error}", file=sys.stderr)
        return 2
    if faults:
        print("\n\n".join(faults), file=sys.stderr)
        return 1
    print("\n".join(kept))
    return 0


if __name__ == "__main__":
    sys.exit(main())
