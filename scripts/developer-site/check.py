#!/usr/bin/env python3
"""What can be known about the developer pages without a compiler and without a Home. The rest is walk.py's work.

  python3 scripts/developer-site/check.py

It exits 1 and says each thing that is wrong. The checks, in the words of the functions below. Standard library only.
"""
import json
import re
import sys
from datetime import date, timedelta

import build
import pages
import refusals
import walk
from pages import ROOT, Wrong

PACKAGES = {"interface-core": ("elastos/wit/packages/core-0.1/package.wit",),
            "interface-ui": ("elastos/wit/packages/ui-0.2/package.wit",),
            "interface-modules": ("elastos/wit/packages/modules-0.1/package.wit",),
            "interface-messaging": ("elastos/wit/packages/messaging-0.1/package.wit",),
            "interface-access": ("elastos/wit/packages/access-0.1/package.wit",)}
# How an app writes a call: the interface's own name, or the one of the app library.
LIBRARY = {"runtime.info": "runtime_info", "identity.context": "identity_context", "random.fill": "random_fill",
           "clock.sleep-until-ms": r"home\.sleep",
           "handles.request": "request_grant", "providers.invoke": "call", "people.choose": "choose_person", "people.again": "person_again",
           "inbox.send": "send_message", "inbox.next-event": "on_message<B: Bus>", "inbox.look-up": "message_state",
           "inbox.shown": "message_shown"}
# Files outside examples/developers that a page may show, and what proves each of them.
PROVEN = {
    "elastos/crates/elastos-server/src/init/part.rs.in": "`capsule init --with-part` writes it; the page builds and uses it",
    "elastos/crates/elastos-server/src/init/starter_with_part.rs.in": "`capsule init --with-part` writes it; the page builds and uses it",
    "examples/app-files/lib.rs": "the page about files builds it; path 15 hands it real files in an installed Home",
    "elastos/tests/fixtures/components/bus-v1/src/lib.rs": "check-elastos-bus-wit.mjs holds its built program to this source",
}
FORBIDDEN = re.compile(r"\b(?:(?i:internet|networks?|carrier)|DIDs?)\b")
DAY = re.compile(r"\b\d{1,2} (?:January|February|March|April|May|June|July|August|September|October|November|December) \d{4}\b")
# Commands that a sentence may name although no page shows their help.
OTHER = ("elastos --version", "elastos home --browser", "elastos init", "elastos setup", "elastos catalog", "elastos capsule")


def every_file_is_a_page():
    """The menu names every page, and every file is on it."""
    files = {path.stem for path in pages.SOURCE.glob("*.md")}
    return [f"docs/developers/{name}.md is not in the menu of pages.py" for name in sorted(files - set(pages.ORDER))]


def the_site_is_built():
    """website/elastos/developers holds what the source gives now."""
    files, found = build.site(), build.there(build.SITE) if build.SITE.is_dir() else {}
    wrong = sorted(name for name in {*files, *found} if files.get(name) != found.get(name))
    return [f"website/elastos/developers/{name} is not what its source gives; run scripts/developer-site/build.py" for name in wrong]


def nothing_comes_from_elsewhere():
    """A page has no script and no form, and loads its style, its pictures and its letters from this site only."""
    wrong = []
    for name, content in build.site().items():
        if not name.endswith((".html", ".css")):
            continue
        text = content.decode()
        for bad in re.findall(r"<(?:script|iframe|form|object|embed|video|audio)\b|\son[a-z]+=|javascript:|@import|style=", text):
            wrong.append(f"{name} has {bad.strip()!r}")
        for address in re.findall(r"(?:\bsrc=|<link[^>]*href=)\"([^\"]*)\"|url\(\"?([^)\"]+)", text):
            place = "".join(address)
            if re.match(r"[a-z]+:|//", place):
                wrong.append(f"{name} loads {place}")
            elif place.startswith("../") and not (build.SITE.parent / place[3:]).is_file():
                wrong.append(f"{name}: there is no {place}")
    return wrong


def every_block_is_walked():
    """A command, an output and a change stand on a page of a walk, and each word for the walk is one that it knows."""
    wrong = []
    for page in pages.every_page():
        for kind, value, line in page.items:
            where = f"docs/developers/{page.name}.md:{line}"
            if kind == "code" and value.kind not in ("from", "install") and "walk" not in page.facts:
                wrong.append(f"{where}: nobody walks through this page, so nobody proves this block")
            if kind == "do" and value.partition(":")[0].strip() not in walk.Walk.DO:
                wrong.append(f"{where}: walk.py does not know {value!r}")
    return wrong


def every_program_is_proven():
    """A shown program is an example that some walk builds, or one of the few files that another test proves."""
    wrong, built = [], set()
    for page in pages.every_page():
        if "walk" in page.facts:
            built |= {re.split(r"[:|]", value)[1].strip() for kind, value, _ in page.items if kind == "do" and value.startswith("example:")}
    here = {path.name for path in walk.EXAMPLES.iterdir() if path.is_dir()}
    wrong += [f"examples/developers/{name}: no walk builds it" for name in sorted(here - built)]
    for page in pages.every_page():
        for block in page.blocks():
            file = block.words.get("from", "")
            if block.language in ("rust", "json", "toml") and file and file not in PROVEN and not file.startswith("examples/developers/"):
                wrong.append(f"docs/developers/{page.name}.md:{block.line}: no test is known to prove {file}")
    return wrong


RESOURCE = re.compile(r"\bresource ([a-z-]+) \{([^{}]*)\}")


def facts(text):
    """What can be read from each handle of a WIT file. Reading them is no call of its own."""
    text = re.sub(r"//[^\n]*", "", text)
    return [one for _, inside in RESOURCE.findall(text) for one in re.findall(r"%?([a-z][a-z0-9-]*): func\b", inside)]


def functions(text):
    """[interface.function] of a WIT file."""
    text, found = RESOURCE.sub("", re.sub(r"//[^\n]*", "", text)), []
    for name, inside in re.findall(r"\binterface ([a-z-]+) \{((?:[^{}]|\{[^{}]*\})*)\}", text):
        found += [f"{name}.{one}" for one in re.findall(r"(?:^|[;{}\s])([a-z][a-z0-9-]*): (?:async )?func\b", inside)]
    return found


def cases(text):
    """{variant: its cases} of a WIT file."""
    text = re.sub(r"//[^\n]*", "", text)
    return {name: re.findall(r"(?:^|,|\{)\s*%?([a-z][a-z-]*)(?=\s*(?:\(|,|$))", re.sub(r"\((?:[^()]|\([^()]*\))*\)", "()", inside))
            for name, inside in re.findall(r"\bvariant ([a-z-]+) \{([^{}]*)\}", text)}


def camel(name):
    return "".join(word.capitalize() for word in name.split("-"))


def every_call_has_an_example():
    """Each function of each package has a heading and a program that calls it, and each case of an answer is explained."""
    wrong = []
    for name, files in PACKAGES.items():
        page = pages.read(name)
        heads = {re.sub(r"[`*]", "", value[1]) for kind, value, _ in page.items if kind == "heading"}
        programs = "\n".join(block.text for block in page.blocks() if block.language == "rust")
        words = programs + "\n".join(str(value) for kind, value, _ in page.items if kind in ("text", "list", "table", "heading"))
        for file in files:
            text = (ROOT / file).read_text()
            for call in functions(text):
                written = LIBRARY.get(call, call.split(".")[1].replace("-", "_"))
                if call not in heads:
                    wrong.append(f"docs/developers/{name}.md has no heading {call}")
                if not re.search(rf"\b{written}\(", programs):
                    wrong.append(f"docs/developers/{name}.md: no program calls {call} ({written})")
            wrong += [f"docs/developers/{name}.md does not explain {fact} of a handle" for fact in facts(text)
                      if not re.search(rf"`{fact}`", words)]
            for variant, names in cases(text).items():
                wrong += [f"docs/developers/{name}.md does not explain {case} of {variant}" for case in names
                          if not re.search(rf"`{case}`|\b{camel(case)}\b", words)]
    return wrong


def the_numbers_are_the_source():
    """Check the visible build limit against the builder's budget and the other limits against Rust constants."""
    wrong = []
    mib = json.loads((ROOT / "elastos/perf-budgets.json").read_text())["standard_app_package_mib"]
    limit = f"{mib} MiB"
    build_row = ["All files in the finished app at build time", limit]
    found_refusal = False
    for _, _, entries in refusals.groups():
        for entry in entries:
            if any(text.startswith("This app is too large.") for text in entry["says"]):
                found_refusal = True
                if re.findall(r"\b\d+ MiB\b", entry["why"]) != [limit]:
                    wrong.append(f"{entry['where']}: explain the finished app limit of {limit}")
    if not found_refusal:
        wrong.append("docs/developers/refusals.txt: missing the finished app size refusal starting with 'This app is too large.'")
    for page in pages.every_page():
        if page.name == "limits" and not any(kind == "table" and build_row in value[1] for kind, value, _ in page.items):
            wrong.append(f"docs/developers/limits.md: the finished app limit in elastos/perf-budgets.json is {limit}")
        for kind, value, line in page.items:
            if kind != "do" or not value.startswith("limit:"):
                continue
            said, _, file = value[6:].partition("|")
            name, _, number = (part.strip() for part in said.partition("="))
            text = (refusals.CRATES / file.strip()).read_text()
            found = re.search(rf"\bconst {re.escape(name)}: [^=]+ =\s*([^;]+);", text)
            if not found or " ".join(found[1].split()) != number:
                wrong.append(f"docs/developers/{page.name}.md:{line}: {name} is {found[1] if found else 'gone'}, not {number}")
    return wrong


def prose(page):
    for kind, value, line in page.items:
        texts = {"heading": lambda: [value[1]], "text": lambda: [value], "list": lambda: value[1],
                 "table": lambda: [*value[0], *(cell for row in value[1] for cell in row)]}.get(kind, list)()
        for text in [page.title, *texts] if line == page.items[0][2] else texts:
            yield text, line


def with_refusals():
    every = pages.every_page()
    every[pages.ORDER.index("refusals")].items += refusals.items()
    return every


def the_last_day_is_the_source():
    """The pages name one day, the last one of `elastos:bus@v1`: the source refuses it from the day after."""
    source = (refusals.CRATES / "elastos-common/src/manifest.rs").read_text()
    last = date.fromisoformat(re.search(r'\bconst BUS_V1_REMOVAL_DATE: &str = "([^"]+)";', source)[1]) - timedelta(days=1)
    said, wrong = f"until the end of {last.day} {last:%B %Y} (UTC)", []
    for page in with_refusals():
        texts = [(text.replace("*", ""), line) for text, line in prose(page)]
        wrong += [f"docs/developers/{page.name}.md:{line}: a day that is not {said!r} in {text[:70]!r}"
                  for text, line in texts if len(DAY.findall(text)) != text.count(said)]
        if page.name in ("bus-v1", "refusals") and not any(said in text for text, _ in texts):
            wrong.append(f"docs/developers/{page.name}.md does not say {said!r}")
    return wrong


def what_stays_is_said():
    """The ten-minute page begins with the folders that its commands put files into, beside Home's own; walk.py looks there."""
    page, word = pages.read("start"), "new files in the ElastOS folder:"
    names = [value[len(word):].strip() for kind, value, _ in page.items if kind == "do" and value.startswith(word)]
    first = next(value for kind, value, _ in page.items if kind == "text")
    return [f"docs/developers/start.md: its first text does not name `{name}`" for name in names if f"`{name}`" not in first] + (
        [] if names else [f"docs/developers/start.md has no {word!r}, so no walk looks what it leaves there"])


def the_words_are_plain():
    """A sentence never uses the four words that Home does not say. The names in the code stand as `code`."""
    return [f"docs/developers/{page.name}.md:{line}: {FORBIDDEN.search(plain)[0]!r} in {text[:70]!r}"
            for page in with_refusals() for text, line in prose(page) for plain in [re.sub(r"`[^`]*`|\]\([^)]*\)", " ", text)] if FORBIDDEN.search(plain)]


def every_named_command_exists():
    """A sentence that names a command names one whose help is on the page of commands."""
    shown = {" ".join(line.split()[:-1]) for block in pages.read("commands").blocks() if block.kind == "run"
             for line in block.text.splitlines() if line.endswith(" --help")}
    wrong = []
    for page in pages.every_page():
        for text, line in prose(page):
            for said in re.findall(r"`(elastos [^`]+)`", text):
                if not any(said == known or said.startswith(f"{known} ") for known in shown) and not (
                        said in OTHER or any(said.startswith(f"{known} ") for known in OTHER[:4])):
                    wrong.append(f"docs/developers/{page.name}.md:{line}: `{said}` is not on the page of commands")
    return wrong


def the_install_line_is_the_public_one():
    line = re.search(r"^curl -fsSL \S+/install\.sh \| bash$", (ROOT / "docs/INSTALL.md").read_text(), re.M)[0]
    return [f"docs/developers/{page.name}.md:{block.line}: docs/INSTALL.md says {line!r}" for page in pages.every_page()
            for block in page.blocks() if block.kind == "install" and block.text.strip() != line]


CHECKS = (every_file_is_a_page, refusals.problems, nothing_comes_from_elsewhere, every_block_is_walked, every_program_is_proven,
          every_call_has_an_example, the_numbers_are_the_source, the_last_day_is_the_source, what_stays_is_said, the_words_are_plain,
          every_named_command_exists, the_install_line_is_the_public_one, the_site_is_built)


def main():
    try:
        wrong = [line for check in CHECKS for line in check()]
    except Wrong as why:
        wrong = [str(why)]
    if wrong:
        sys.exit("\n".join(wrong) + f"\n[developer-site] {len(wrong)} things are wrong")
    blocks = sum(len(page.blocks()) for page in pages.every_page())
    print(f"[developer-site] {len(pages.ORDER)} pages, {blocks} blocks and {sum(len(rows) for _, _, rows in refusals.groups())} refusals fit their source")


if __name__ == "__main__":
    main()
