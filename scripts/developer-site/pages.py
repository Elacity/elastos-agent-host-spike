"""The developer pages as their authors write them: docs/developers/*.md.

A page is a text that a person reads and a walk that a test makes. Every code block says after its language how it is
proven, and a block that does not say it is refused here, so no page can show a command or a program that nobody tried:

  sh run              the commands work, one block after the other, in the folder where the last block ended
  sh run fails        the last command is refused; the block after it says with which words
  sh preview          the command goes on running; the lines below it use the app that it shows
  sh owner="..."      the command waits until the owner has read exactly these words in Home and approved; with `fails`
                      Home declines it all the same
  sh setup            Rust setup on the clean machine, or the builder setup linked from the test page
  sh install          the public command that brings ElastOS; it must be the one in docs/INSTALL.md
  text says           what the last command printed, line by line. `<name>` keeps a value for later, and `…` is any text
  text says any-order the same for a list whose order means nothing
  rust|toml|json|wit from=FILE [part=NAME|item=NAME]   a file of this repository that a test compiles or reads
  json merge=FILE     these fields go into that file of the project
  rust replace=FILE and then `rust with`               the first text stands in that file once; the second one replaces it

Lines in HTML comments are for the walk and not for the reader: `<!-- screen: Presses: 1 -->`. walk.py knows their words.
Standard library only; macOS ships Python 3.9.
"""
import re
import shlex
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "docs/developers"

# The pages in the order of the menu. A page that is not here is not in the site, and check.py says so.
MENU = (
    ("Begin", ("index", "start", "app", "files", "test")),
    ("The interface", ("interfaces", "interface-core", "interface-ui", "interface-modules", "interface-messaging",
                       "interface-access")),
    ("Rules", ("permissions", "manifest", "limits")),
    ("Give it to people", ("publish", "updates", "withdraw", "paid")),
    ("Look up", ("commands", "bus-v1", "refusals", "examples")),
)
ORDER = tuple(name for _, names in MENU for name in names)
KINDS = {"sh": {"run", "preview", "owner", "setup", "install"}, "text": {"says"}, "rust": {"from", "replace", "with"},
         "json": {"from", "merge"}, "toml": {"from"}, "wit": {"from"}}


class Wrong(Exception):
    """A page that nobody could prove or read. The text names the page and the line."""


@dataclass
class Code:
    language: str
    kind: str
    words: dict
    text: str  # what the reader sees
    line: int


@dataclass
class Page:
    name: str
    title: str = ""
    facts: dict = field(default_factory=dict)  # walk: the walk it belongs to; short: its name in the menu
    items: list = field(default_factory=list)  # (kind, value, line)

    def blocks(self):
        return [value for kind, value, _ in self.items if kind == "code"]


def anchor(text):
    """The name of a heading in a link, as GitHub makes it."""
    plain = re.sub(r"[`*]", "", text).lower()
    return re.sub(r"\s", "-", re.sub(r"[^\w\s-]", "", plain))


def part_of(text, name, where):
    """The lines between `// [name]` and `// [/name]`, moved to the left edge."""
    lines = text.splitlines()
    begin = [n for n, line in enumerate(lines) if line.strip() == f"// [{name}]"]
    end = [n for n, line in enumerate(lines) if line.strip() == f"// [/{name}]"]
    if len(begin) != 1 or len(end) != 1 or end[0] <= begin[0]:
        raise Wrong(f"{where}: no single part {name}")
    kept = [line for line in lines[begin[0] + 1:end[0]] if not MARK.fullmatch(line.strip())]
    edge = min((len(line) - len(line.lstrip()) for line in kept if line.strip()), default=0)
    return "\n".join(line[edge:] for line in kept).strip("\n") + "\n"


MARK = re.compile(r"// \[/?[a-z0-9-]+\]")


def item_of(text, name, where):
    """`interface clock`, `record grant` or `send` from a WIT file, whole."""
    found = re.search(rf"^[ \t]*{re.escape(name)}\b[^\n;{{]*(?=[;{{])", text, re.M)
    if not found:
        raise Wrong(f"{where}: no {name}")
    at, depth = found.end(), 0
    while True:
        depth += {"{": 1, "}": -1}.get(text[at], 0)
        at += 1
        if depth == 0:
            break
    lines = text[found.start():at].splitlines()
    edge = len(lines[0]) - len(lines[0].lstrip())
    return "\n".join(line[edge:] if line[:edge].isspace() else line for line in lines) + "\n"


def shown_file(words, where):
    path = ROOT / words["from"]
    if not path.is_file() or ROOT not in path.resolve().parents:
        raise Wrong(f"{where}: there is no {words['from']}")
    text = path.read_text()
    if "part" in words:
        return part_of(text, words["part"], where)
    if "item" in words:
        return item_of(text, words["item"], where)
    return "".join(line for line in text.splitlines(keepends=True) if not MARK.fullmatch(line.strip()))


def code(info, body, line, where):
    language, *rest = shlex.split(info) or [""]
    if language not in KINDS:
        raise Wrong(f"{where}: a block begins with one of {', '.join(sorted(KINDS))}, not {language or 'nothing'}")
    words = {}
    for word in rest:
        name, equals, value = word.partition("=")
        words[name] = value if equals else True
    kinds = [name for name in words if name in KINDS[language]]
    if len(kinds) != 1:
        raise Wrong(f"{where}: this block does not say how it is proven ({', '.join(sorted(KINDS[language]))})")
    allowed = {"run": {"fails"}, "owner": {"fails"}, "says": {"any-order"}, "from": {"part", "item"}}.get(kinds[0], set())
    if set(words) - {kinds[0]} - allowed:
        raise Wrong(f"{where}: unknown words {sorted(set(words) - {kinds[0]} - allowed)}")
    if kinds[0] == "from":
        if body.strip():
            raise Wrong(f"{where}: this block shows a file, so it has no text of its own")
        body = shown_file(words, where)
    if not body.strip():
        raise Wrong(f"{where}: an empty block")
    return Code(language, kinds[0], words, body, line)


def read(name, text=None):
    """One page. `text` is for the tests of this reader."""
    file = SOURCE / f"{name}.md"
    lines = (file.read_text() if text is None else text).splitlines()
    page, at = Page(name), 0

    def where(line):
        return f"docs/developers/{name}.md:{line + 1}"

    while at < len(lines):
        line, begin = lines[at], at
        if not line.strip():
            at += 1
        elif line.startswith("```"):
            stop = next((n for n in range(at + 1, len(lines)) if lines[n].rstrip() == "```"), None)
            if stop is None:
                raise Wrong(f"{where(at)}: a block without an end")
            block = code(line[3:].strip(), "".join(f"{row}\n" for row in lines[at + 1:stop]), at + 1, where(at))
            page.items.append(("code", block, at + 1))
            at = stop + 1
        elif line.startswith("<!--"):
            stop = next((n for n in range(at, len(lines)) if lines[n].rstrip().endswith("-->")), None)
            if stop is None:
                raise Wrong(f"{where(at)}: a comment without an end")
            said = " ".join(row.strip() for row in lines[at:stop + 1])[4:-3].strip()
            word, _, rest = said.partition(":")
            if word in ("walk", "short"):
                page.facts[word] = rest.strip()
            else:
                page.items.append(("do", said, at + 1))
            at = stop + 1
        elif (head := re.fullmatch(r"(#{1,3}) (.+)", line)):
            if len(head[1]) == 1:
                if page.title:
                    raise Wrong(f"{where(at)}: a second title")
                page.title = head[2]
            else:
                page.items.append(("heading", (len(head[1]), head[2]), at + 1))
            at += 1
        elif line.startswith("|"):
            rows = []
            while at < len(lines) and lines[at].startswith("|"):
                cells = [cell.strip().replace("\0", "|") for cell in
                         lines[at].strip().strip("|").replace("\\|", "\0").split("|")]
                rows.append(cells)
                at += 1
            if len(rows) < 3 or not all(re.fullmatch(r":?-+:?", cell) for cell in rows[1]):
                raise Wrong(f"{where(begin)}: a table has a head, a line of dashes, and rows")
            if len({len(row) for row in rows}) != 1:
                raise Wrong(f"{where(begin)}: the rows of this table differ in length")
            page.items.append(("table", (rows[0], rows[2:]), begin + 1))
        elif re.match(r"- |\d+\. ", line):
            ordered, entries = line[0] != "-", []
            while at < len(lines) and lines[at].strip():
                start = re.match(r"- |\d+\. ", lines[at])
                if start and (lines[at][0] != "-") == ordered:
                    entries.append(lines[at][start.end():])
                elif entries and lines[at].startswith("  "):
                    entries[-1] += " " + lines[at].strip()
                else:
                    raise Wrong(f"{where(at)}: this line does not belong to the list above it")
                at += 1
            page.items.append(("list", (ordered, entries), begin + 1))
        elif re.match(r"[#>*]", line) and not line.startswith("**"):
            raise Wrong(f"{where(at)}: this site knows titles, texts, lists, tables and blocks, and not this")
        else:
            rows = []
            while at < len(lines) and lines[at].strip() and not re.match(r"```|<!--|#|\||- |\d+\. ", lines[at]):
                rows.append(lines[at].strip())
                at += 1
            page.items.append(("text", " ".join(rows), begin + 1))
    if not page.title:
        raise Wrong(f"{where(0)}: the page has no title")
    return page


def every_page():
    return [read(name) for name in ORDER]
