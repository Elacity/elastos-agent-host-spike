"""The page of refusals: docs/developers/refusals.txt, held to the source code in both directions.

Every sentence that the files below can say to a developer is on the page, or in refusals-aside.txt with the reason why it
is none. Every sentence on the page is in one of those files. So a refusal that somebody adds, changes or removes shows up
here before a developer looks for it in vain. What a sentence fills in, such as a name, is written `…`.

  python3 scripts/developer-site/refusals.py           say what is missing on either side
  python3 scripts/developer-site/refusals.py --new     print an entry to fill in for each missing sentence
"""
import json
import re
import sys
from pathlib import Path

import rust_words
from pages import ROOT, SOURCE, Wrong

LIST, ASIDE = SOURCE / "refusals.txt", SOURCE / "refusals-aside.txt"
CRATES = ROOT / "elastos/crates"
# What speaks to a developer: the app library, the calls of an app, the manifest, the developer's commands, the checks at
# install and at every start, publishing and the catalog.
SOURCES = tuple(f"{crate}/src/{name}.rs" for crate, names in (
    ("elastos-capsule-os", ("app", "export", "host", "messages", "parts", "seen", "ui")),
    ("elastos-frame-rules", ("lib", "picture")),
    ("elastos-module-record", ("lib",)),
    ("elastos-common", ("manifest", "pinned_manifest", "access_witness", "capsule_manifest_file", "localhost", "wit_pins")),
    ("elastos-guest", ("bus",)),
    ("elastos-compute", ("providers/component", "providers/component/messages", "providers/component/resident_start", "providers/component/people",
                         "providers/bus2_ui", "providers/bus2_ui/accepted", "providers/bus2_stream", "providers/module_instantiate")),
    ("elastos-server", (
        "init", "init_cmd", "app_library", "build_cmd", "build_list", "c_apps", "build_cmd/c_lang", "build_cmd/encode", "build_cmd/hermetic",
        "build_cmd/hermetic_vendor", "build_cmd/modules", "build_cmd/parts", "build_cmd/size", "dev_cmd", "dev_host", "publisher_key",
        "bundle_admission", "bundle_admission/resources", "stage_cmd", "ask_publisher", "app_cmd", "app_install", "third_party_install", "worker_resident",
        "app_data", "app_openers", "access_gate", "paid_witness", "capsule_publish_cmd", "marketplace_capsule_publish",
        "marketplace_capsule_discovery", "app_catalog", "app_catalog_sync", "bundle_revocation", "resource_bridge", "resource_bridge/requests",
        "provider_resource", "api/gateway_home_publisher_trust", "api/gateway_marketplace_capsules", "component", "runtime",
         "principal_did", "carrier_bundle_transfer", "api/home_door", "api/home_door/cards", "api/home_door/entrance",
         "api/handlers/capability", "api/gateway_home_cli_mint", "api/gateway_inspect_actions/plan_files",
         "resource_bridge/principal_file")),
) for name in names)
# Files that are about something else and say one sentence to a developer. The sentence has to stand there.
SINGLE = {"elastos-compute/src/providers/component/handles.rs": ("this app has too many handles, and has to let go of some",),
          "elastos-compute/src/providers/component/app_bus.rs": ("this app was not given such a file",),
          "elastos-server/src/resource_bridge/capability_wait.rs": (
              "This question still waits for your answer in Inbox.",),
          "elastos-server/src/main.rs": ("No trusted source for this publisher",),
          "elastos-server/src/security_cmd.rs": ("Start Home first. This command needs a running Home.",)}


def plain(text):
    """A sentence of the source as the page writes it: `{name}` and `{error:?}` are `…`."""
    signs = {"{{": "{", "}}": "}"}
    return " ".join(re.sub(r"\{\{|\}\}|\{[^{}]*\}", lambda found: signs.get(found[0], "…"), text).split())


def in_english(source):
    """The source with the sentences in it that stand in words/ (docs/WORDS.md), each in the line of its key."""
    if not WORDS:
        for file in sorted((ROOT / "words/en").glob("*.json")):
            WORDS.update(json.loads(file.read_text()))

    def text(found):
        said = WORDS.get(found[2])
        return found[0] if not isinstance(said, str) else {"say": "", "told": "", "said": "format!("}.get(found[1], "println!(") + (
            '"' + said.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"') + ("" if found[1] in ("say", "told") else found[3])
    source = re.sub(r'\b(say|told)!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"\s*,?\s*(\))', text, source)
    return re.sub(r'\b(said|tell|tell_error)!\(\s*"([a-z][a-z0-9-]*\.[a-z0-9_]+)"()', text, source)


WORDS = {}


def spoken():
    """{sentence: [where it stands]} of the source files."""
    found = {}
    for name in SOURCES:
        path = CRATES / name
        if not path.is_file():
            raise Wrong(f"{name} is gone; scripts/developer-site/refusals.py names the files that speak to a developer")
        for text, line in rust_words.sentences(in_english(path.read_text())):
            if (said := plain(text)).strip("… .,:;'\"`()"):
                found.setdefault(said, []).append(f"elastos/crates/{name}:{line}")
    for name, wanted in SINGLE.items():
        for text, line in rust_words.sentences(in_english((CRATES / name).read_text())):
            if text in wanted:
                found.setdefault(text, []).append(f"elastos/crates/{name}:{line}")
    return found


def groups(text=None):
    """[(title, words, [refusal])] of the page; a refusal is a dict with title, says, why, do."""
    text, found = LIST.read_text() if text is None else text, []
    for number, line in enumerate(text.splitlines(), 1):
        where, (word, _, rest) = f"docs/developers/refusals.txt:{number}", line.partition(" ")
        rest = rest.strip()
        if not line.strip() or word == "#":
            continue
        if word == "==":
            found.append((rest, [], []))
        elif not found:
            raise Wrong(f"{where}: this line belongs to no group")
        elif word == "about":
            found[-1][1].append(rest)
        elif word == "=":
            found[-1][2].append({"title": rest, "says": [], "why": "", "do": "", "where": where})
        elif word in ("says", "why", "do") and found[-1][2]:
            entry = found[-1][2][-1]
            if word == "says":
                entry["says"].append(rest)
            elif entry[word]:
                raise Wrong(f"{where}: a second `{word}`")
            else:
                entry[word] = rest
        else:
            raise Wrong(f"{where}: a line begins with ==, about, =, says, why or do")
    for title, _, entries in found:
        for entry in entries:
            empty = [word for word in ("says", "why", "do") if not entry[word]]
            if empty:
                raise Wrong(f"{entry['where']}: {entry['title']!r} has no {' and no '.join(empty)}")
        if not entries:
            raise Wrong(f"docs/developers/refusals.txt: the group {title!r} is empty")
    return found


def asides(text=None):
    """{sentence or its beginning: the reason}. A line begins with `names` and holds single words, or with `text`."""
    text, reason, found = ASIDE.read_text() if text is None else text, "", {}
    for number, line in enumerate(text.splitlines(), 1):
        word, _, rest = line.partition(" ")
        if not line.strip() or word == "#":
            continue
        if word == "==":
            reason = rest.strip()
            continue
        if not reason or word not in ("names", "text"):
            raise Wrong(f"docs/developers/refusals-aside.txt:{number}: a line begins with names or text, below a reason")
        for said in rest.split() if word == "names" else [rest.strip()]:
            if said in found:
                raise Wrong(f"docs/developers/refusals-aside.txt:{number}: {said!r} stands there twice")
            found[said] = reason
    return found


def compare(said, listed, aside):
    """(sentences of the source that are nowhere, sentences of the page that no source says, asides that no source says)."""
    begins = {text[:-2]: text for text in aside if text.endswith(" …") and len(text) > 20}

    def beside(text):
        return text in aside or any(text.startswith(start) for start in begins)
    missing = sorted(text for text in said if text not in listed and not beside(text))
    gone = sorted(text for text in listed if text not in said)
    idle = sorted(text for text in aside if text not in said and not (
        text[:-2] in begins and any(one.startswith(text[:-2]) for one in said)))
    return missing, gone, idle


def look():
    said, listed, aside = spoken(), {}, asides()
    for _, _, entries in groups():
        for entry in entries:
            for text in entry["says"]:
                if text in listed or text in aside:
                    raise Wrong(f"{entry['where']}: {text!r} stands twice")
                listed[text] = entry
    return said, *compare(said, listed, aside)


def problems():
    """What is wrong between the page and the source, one line each."""
    said, missing, gone, idle = look()
    return ([f"{said[text][0]}: the page of refusals lacks {text!r}" for text in missing]
            + [f"docs/developers/refusals.txt: no source file says {text!r} any more" for text in gone]
            + [f"docs/developers/refusals-aside.txt: no source file has {text!r} any more" for text in idle])


def items():
    """The entries as the reader of pages.py would give them."""
    found = []
    for title, about, entries in groups():
        found.append(("heading", (2, title), 0))
        found += [("text", line, 0) for line in about]
        for entry in entries:
            found.append(("heading", (3, entry["title"]), 0))
            found.append(("said", entry["says"], 0))
            found.append(("text", entry["why"], 0))
            found.append(("text", f"**What to do.** {entry['do']}", 0))
    return found


def main():
    if "--new" in sys.argv[1:]:
        said, missing, _, _ = look()
        for text in sorted(missing, key=lambda text: said[text][0]):
            print(f"# {said[text][0]}\n= TITLE\nsays {text}\nwhy \ndo \n")
        return
    wrong = problems()
    print("\n".join(wrong) or f"[refusals] {sum(len(entries) for _, _, entries in groups())} entries cover every sentence")
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
