"""Refuse a core-calls citation the worktree does not support.

One parser. ``problems`` is the only function that decides a citation.
"""

import bisect
import functools
import hashlib
import re
import subprocess
import unicodedata
from pathlib import Path

# One line: the prefix, a space, and forty lowercase hex digits.
PIN_LINE = re.compile(r"Pinned commit: ([0-9a-f]{40})")

# The ::func alternative is tried before :start.
CITATION = re.compile(
    r"(?P<path>(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+\.[A-Za-z0-9_.-]+)"
    r"(?:::(?P<func>[A-Za-z_][A-Za-z0-9_]*)|:(?P<start>[1-9][0-9]*)(?:-(?P<end>[1-9][0-9]*))?)"
)

DRAFT = Path("lab/bus-v2-proposal/CORE-CALLS-PROPOSAL.md")

# The lines that the draft cites, as they were at its pinned commit. That
# commit is not in every copy of the project, so the lines stand in the tree,
# and the digest keeps them as they were. A draft that cites another line of
# that commit adds it there, with a new digest.
KEPT = Path(__file__).resolve().parent / "pinned-lines.txt"
KEPT_SHA256 = "e6068419491b58afe6d146c0a9b992eacd424f6d50cac767b9b1e689974ac524"
# What stands for a line that is not kept: no code, and not an empty line.
NOT_KEPT = "(this line is not kept)"

# A prose backtick span that looks like code is a claim: one of its lines must
# hold a path:line citation. A plain identifier and a file name are not code.
CODE_MARKS = ("::", "->", "=", "(", ")", "[", "]", "{", "}", "<", ">",
              "+", "*", "&", "|", "%", "^", ";", "!", "?")
SPACED_OPERATOR = re.compile(r"\s[-/<>]\s")
DOTTED_CHAIN = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:\.(?:[A-Za-z_][A-Za-z0-9_]*|[0-9]+))+")
CODE_KEYWORD = re.compile(
    r"\b(?:pub|struct|enum|trait|impl|fn|let|mut|return|break|record|"
    r"variant|resource|interface|world|func|type|const|static|match|if|"
    r"else|while|loop|for|use|mod|async|await|unsafe|import|export|"
    r"include|constructor)\b"
)
FILE_NAME = re.compile(r"(?:[A-Za-z0-9_.-]+/)*[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}")
FILE_EXTENSIONS = frozenset(
    ("rs", "json", "toml", "md", "wit", "py", "js", "mjs", "html", "css", "txt",
     "yaml", "yml", "lock", "sh", "wasm", "example", "pb", "bin", "ts", "c", "h")
)
CODE_WORDS = frozenset(
    ("fn", "let", "mut", "pub", "impl", "struct", "enum", "trait", "const",
     "static", "use", "mod", "match", "if", "else", "for", "while", "loop",
     "return", "self", "super", "crate", "as", "in", "where", "dyn", "ref",
     "move", "unsafe", "async", "await", "type", "interface", "world",
     "resource", "record", "variant", "flags", "tuple", "list", "option",
     "result", "future", "stream", "func", "include", "export", "import",
     "constructor")
)

# Section 0 states each core-call proposal once. Each group starts with a
# heading, and its propose lines stand under that heading.
SECTION_0 = "## 0. What this proposes"
SECTION_1 = "## 1. Agent identity"
PROPOSE = "propose:"
PROPOSE_LINE = re.compile(r"(?<![A-Za-z0-9_])propose:")
PROPOSE_PARTS = ("Name:", "Inputs:", "Refusal:", "Owner:")
PROPOSE_NAME = re.compile(r"(?:^|\. )Name: ([^.]+)\.")

# The six core calls. Each one owns one propose line, named by its Name: field,
# so a group with two calls cannot pass on one of them.
PROPOSE_CALLS = (
    ("A3", "agent principal"),
    ("A3", "owned journal root"),
    ("A4", "hosted model call"),
    ("A5", "grant handle"),
    ("A7", "usage reservation"),
    ("B2", "typed operation"),
)
PROPOSE_GROUPS = "|".join(dict.fromkeys(re.escape(group) for group, _ in PROPOSE_CALLS))
PROPOSE_GROUP = re.compile(r"^(" + PROPOSE_GROUPS + r")\. ")

# Draft prose uses ASCII letters/digits and these punctuation marks, all inert
# inside these line forms. Hashes belong only to the fixed ATX heading prefixes.
SECTION_0_CHAR = re.compile(r"[A-Za-z0-9 ',.\-:;]")

# The groups that must hold at least one propose line.
PROPOSE_REQUIRED = ("A3", "A5", "A7", "B2")

# The one owned citation. Its quotation stays unchecked until a slice owns it.
OWNED_SPAN = "examples/agent-host/src/lib.rs:3754"
OWNED_MARKER = "`" + OWNED_SPAN + "`"

# Its quotation is the second indented line after the owned span.
NEXT_SPAN = "examples/agent-host/src/lib.rs:3755"

# Its quotation is the last indented line after the marker span, source line 8162.
MARKER_SPAN = "examples/agent-host/src/lib.rs:8162"
MARKER_MARKER = "`" + MARKER_SPAN + "`"

# Its quotation is the last indented line after the launching span, source line 8168.
LAUNCHING_SPAN = "examples/agent-host/src/lib.rs:8168"
LAUNCHING_MARKER = "`" + LAUNCHING_SPAN + "`"

# Its quotation is the third indented line after the asks span, source line 8149.
ASKS_SPAN = "examples/agent-host/src/lib.rs:8149"
ASKS_MARKER = "`" + ASKS_SPAN + "`"

# Its quotation is the first indented line after the deny span, source line 3526.
DENY_SPAN = "examples/agent-host/src/lib.rs:3526"
DENY_MARKER = "`" + DENY_SPAN + "`"

# Its quotation is the second indented line after the mint span, source line 3549.
MINT_SPAN = "examples/agent-host/src/lib.rs:3549"
MINT_MARKER = "`" + MINT_SPAN + "`"

# Its quotation is the second indented line after the journal span, source line 3757.
JOURNAL_SPAN = "examples/agent-host/src/lib.rs:3757"
JOURNAL_MARKER = "`" + JOURNAL_SPAN + "`"

# Its quotation is the first indented line after the grant span, source line 3767.
GRANT_SPAN = "examples/agent-host/src/lib.rs:3767"
GRANT_MARKER = "`" + GRANT_SPAN + "`"

# Its quotation is the write ask, remainder 16 after the write span, source line 3849.
WRITE_SPAN = "examples/agent-host/src/lib.rs:3849"
WRITE_MARKER = "`" + WRITE_SPAN + "`"

# Its quotation is the read ask, remainder 17 after the read span, source line 3850.
READ_SPAN = "examples/agent-host/src/lib.rs:3850"
READ_MARKER = "`" + READ_SPAN + "`"

# Its quotation is the doc line, remainder 0 after the write-body span, source
# line 3961.
BODY_DOC_SPAN = "examples/agent-host/src/lib.rs:3961"
BODY_DOC_MARKER = "`" + BODY_DOC_SPAN + "`"

# Its quotation is the missing-revision arm, remainder 5 after the write-body
# span, source line 3966.
CREATE_ONLY_SPAN = "examples/agent-host/src/lib.rs:3966"
CREATE_ONLY_MARKER = "`" + CREATE_ONLY_SPAN + "`"

# Its quotation is the present-revision arm, remainder 6 after the write-body
# span, source line 3967.
PRESENT_REVISION_SPAN = "examples/agent-host/src/lib.rs:3967"
PRESENT_REVISION_MARKER = "`" + PRESENT_REVISION_SPAN + "`"

# Its quotation is remainder 7 after the condition span, source line 3935.
APPEND_CONDITION_SPAN = "examples/agent-host/src/lib.rs:3935"
APPEND_CONDITION_MARKER = "`" + APPEND_CONDITION_SPAN + "`"

# Its quotation is remainder 8 after the condition span, source line 3936.
HOST_PATH_ERR_SPAN = "examples/agent-host/src/lib.rs:3936"
HOST_PATH_ERR_MARKER = "`" + HOST_PATH_ERR_SPAN + "`"

# Its quotation is remainder 19 after the condition span, source line 3947.
HELD_ERR_SPAN = "examples/agent-host/src/lib.rs:3947"
HELD_ERR_MARKER = "`" + HELD_ERR_SPAN + "`"

# Its quotation is remainder 1 after the append span, source line 4023.
APPEND_CAP_SPAN = "examples/agent-host/src/lib.rs:4023"
APPEND_CAP_MARKER = "`" + APPEND_CAP_SPAN + "`"

# Its quotation is remainder 10 after the append range span, source line 4032.
APPEND_CALL_SPAN = "examples/agent-host/src/lib.rs:4032"

# The one range span holds the call line and the held return. It names the
# one-line arm of both decisions and is never a target for ``_span_target``.
APPEND_RANGE_SPAN = "examples/agent-host/src/lib.rs:4032-4033"
APPEND_RANGE_MARKER = "`" + APPEND_RANGE_SPAN + "`"

# Its quotation is remainder 11 after the append range span, source line 4033.
OUTCOME_HELD_SPAN = "examples/agent-host/src/lib.rs:4033"

# Its quotation is remainder 13 after the invoke span, source line 4061.
WRITE_INVOKE_SPAN = "examples/agent-host/src/lib.rs:4061"
WRITE_INVOKE_MARKER = "`" + WRITE_INVOKE_SPAN + "`"

# Its quotation is the Read arm, remainder 8 after the kind span, source line 8187.
KIND_READ_SPAN = "examples/agent-host/src/lib.rs:8187"
KIND_READ_MARKER = "`" + KIND_READ_SPAN + "`"

# Its quotation is the Edit arm, remainder 9 after the kind span, source line 8188.
KIND_EDIT_SPAN = "examples/agent-host/src/lib.rs:8188"
KIND_EDIT_MARKER = "`" + KIND_EDIT_SPAN + "`"

# Its quotation is the Restore arm, remainder 11 after the kind span, source line 8190.
KIND_RESTORE_SPAN = "examples/agent-host/src/lib.rs:8190"
KIND_RESTORE_MARKER = "`" + KIND_RESTORE_SPAN + "`"

# Its quotation is the Run arm, the one indented line after the run span, source line 8189.
KIND_RUN_SPAN = "examples/agent-host/src/lib.rs:8189"
KIND_RUN_MARKER = "`" + KIND_RUN_SPAN + "`"

# Its quotation is the Hosted arm, the one indented line after the hosted span, source line 8191.
KIND_HOSTED_SPAN = "examples/agent-host/src/lib.rs:8191"
KIND_HOSTED_MARKER = "`" + KIND_HOSTED_SPAN + "`"

# Its quotation is the Child arm, the one indented line after the child span, source line 8192.
KIND_CHILD_SPAN = "examples/agent-host/src/lib.rs:8192"
KIND_CHILD_MARKER = "`" + KIND_CHILD_SPAN + "`"

# Its quotation is the Init arm, the one indented line after the init span, source line 8193.
KIND_INIT_SPAN = "examples/agent-host/src/lib.rs:8193"
KIND_INIT_MARKER = "`" + KIND_INIT_SPAN + "`"

# Its quotation is the JournalAppend arm, the one indented line after the append span,
# source line 8194.
KIND_APPEND_SPAN = "examples/agent-host/src/lib.rs:8194"
KIND_APPEND_MARKER = "`" + KIND_APPEND_SPAN + "`"

# Its quotation is remainder 4 after the observe span, source line 2067.
OBSERVE_SPAN = "examples/agent-host/src/lib.rs:2067"
OBSERVE_MARKER = "`" + OBSERVE_SPAN + "`"

# Its quotation is remainder 7 after the request span, source line 2741.
REVISION_SPAN = "examples/agent-host/src/lib.rs:2741"
REVISION_MARKER = "`" + REVISION_SPAN + "`"

# Its quotation is remainder 15 after the request span, source line 2749.
OP_SPAN = "examples/agent-host/src/lib.rs:2749"
OP_MARKER = "`" + OP_SPAN + "`"

# Its quotation is the no-process remainder, remainder 1 after the run span,
# source line 2958.
NO_PROCESS_SPAN = "examples/agent-host/src/lib.rs:2958"
NO_PROCESS_MARKER = "`" + NO_PROCESS_SPAN + "`"

# Its quotation is the seat line, remainder 24 after the run span, source line
# 2981.
SEAT_SPAN = "examples/agent-host/src/lib.rs:2981"
SEAT_MARKER = "`" + SEAT_SPAN + "`"

# Its quotation is remainder 4 after the restore span, source line 3308.
NO_WRITE_SPAN = "examples/agent-host/src/lib.rs:3308"
NO_WRITE_MARKER = "`" + NO_WRITE_SPAN + "`"

# Its quotation is remainder 1 after the hosted span, source line 3339.
NO_PROVIDER_SPAN = "examples/agent-host/src/lib.rs:3339"
NO_PROVIDER_MARKER = "`" + NO_PROVIDER_SPAN + "`"

# Its quotation is remainder 1 after the child span, source line 3360.
CHILD_SPAN = "examples/agent-host/src/lib.rs:3360"
CHILD_MARKER = "`" + CHILD_SPAN + "`"

# Its quotation is remainder 11 after the child span, source line 3370.
NARROWER_SPAN = "examples/agent-host/src/lib.rs:3370"
NARROWER_MARKER = "`" + NARROWER_SPAN + "`"

# Its quotation is remainder 23 after the child span, source line 3382.
CHILD_GRANT_NONE_SPAN = "examples/agent-host/src/lib.rs:3382"
CHILD_GRANT_NONE_MARKER = "`" + CHILD_GRANT_NONE_SPAN + "`"

# Its quotation is remainder 1 after the project span, source line 3387.
PROJECT_SPAN = "examples/agent-host/src/lib.rs:3387"
PROJECT_MARKER = "`" + PROJECT_SPAN + "`"

# Its quotation is remainder 17 after the project span, source line 3403.
PROJECT_RESOURCE_SPAN = "examples/agent-host/src/lib.rs:3403"
PROJECT_RESOURCE_MARKER = "`" + PROJECT_RESOURCE_SPAN + "`"

# Its quotation is remainder 17 after the authorize span, source line 3449.
AUTHORIZE_SPAN = "examples/agent-host/src/lib.rs:3449"
AUTHORIZE_MARKER = "`" + AUTHORIZE_SPAN + "`"

# Its quotation is the child-host doc line, remainder 0 after the child host
# span, source line 3455.
CHILD_HOST_DOC_SPAN = "examples/agent-host/src/lib.rs:3455"
CHILD_HOST_DOC_MARKER = "`" + CHILD_HOST_DOC_SPAN + "`"

# Its quotation is the empty-journal line, remainder 15 after the empty-journal
# span, source line 3470.
EMPTY_JOURNAL_SPAN = "examples/agent-host/src/lib.rs:3470"
EMPTY_JOURNAL_MARKER = "`" + EMPTY_JOURNAL_SPAN + "`"

# Its quotation is the admit-system line, remainder 16 after the admit-system
# span, source line 3471.
ADMIT_SYSTEM_SPAN = "examples/agent-host/src/lib.rs:3471"
ADMIT_SYSTEM_MARKER = "`" + ADMIT_SYSTEM_SPAN + "`"

# Its quotation is the inherited arm, remainder 1 after the inherited span,
# source line 3474.
INHERITED_ERR_SPAN = "examples/agent-host/src/lib.rs:3474"
INHERITED_ERR_MARKER = "`" + INHERITED_ERR_SPAN + "`"

# Its quotation is the parent-grant arm, remainder 3 after the grant span,
# source line 3482.
GRANT_PARENT_SPAN = "examples/agent-host/src/lib.rs:3482"
GRANT_PARENT_MARKER = "`" + GRANT_PARENT_SPAN + "`"

# Its quotation is remainder 5 after the declaration span, source line 8488.
COVER_SPAN = "examples/agent-host/src/lib.rs:8488"
COVER_MARKER = "`" + COVER_SPAN + "`"

# Its quotation is remainder 4 after the edit range span, source line 2421.
EDIT_RANGE_SPAN = "examples/agent-host/src/lib.rs:2421-2422"
EDIT_RANGE_MARKER = "`" + EDIT_RANGE_SPAN + "`"
EDIT_START_SPAN = "examples/agent-host/src/lib.rs:2421"
EDIT_END_SPAN = "examples/agent-host/src/lib.rs:2422"

# Its quotation is remainder 0 after the request span, source line 2720.
REQUEST_SPAN = "examples/agent-host/src/lib.rs:2720"
REQUEST_MARKER = "`" + REQUEST_SPAN + "`"

# Its quotation is remainder 2 after the is-write span, source line 3290.
IS_WRITE_SPAN = "examples/agent-host/src/lib.rs:3290"
IS_WRITE_MARKER = "`" + IS_WRITE_SPAN + "`"

# Its quotation is remainder 8 after the scheme span, source line 123.
SCHEME_SPAN = "elastos/crates/elastos-server/src/provider_resource.rs:123"
SCHEME_MARKER = "`" + SCHEME_SPAN + "`"

# Its quotation is the one remainder after the read-action span, source line 189.
READ_ACTION_SPAN = "elastos/crates/elastos-server/src/provider_resource.rs:189"
READ_ACTION_MARKER = "`" + READ_ACTION_SPAN + "`"

# Its quotation is remainder 3 after the write-action span, source line 190.
WRITE_ACTION_SPAN = "elastos/crates/elastos-server/src/provider_resource.rs:190"
WRITE_ACTION_MARKER = "`" + WRITE_ACTION_SPAN + "`"

# Its quotation is remainder 5 after the write-action walk, source line 192.
DEFAULT_ACTION_SPAN = "elastos/crates/elastos-server/src/provider_resource.rs:192"
DEFAULT_ACTION_MARKER = "`" + DEFAULT_ACTION_SPAN + "`"

# Its quotation is the removal at the end of the activation, source line 218.
RESIDENT_REL = "elastos/crates/elastos-compute/src/providers/component.rs"
RESIDENT_RUN_SPAN = RESIDENT_REL + ":218"
RESIDENT_RUN_MARKER = "`" + RESIDENT_RUN_SPAN + "`"

# Its quotation is the contract error in the stop body, source line 232.
RESIDENT_STOP_SPAN = RESIDENT_REL + ":232"
RESIDENT_STOP_MARKER = "`" + RESIDENT_STOP_SPAN + "`"

# Its quotation is the one export the capsule kernel provides, source line 87.
RESIDENT_EXPORT_SPAN = "elastos/wit/elastos-bus-v1.wit:87"
RESIDENT_EXPORT_MARKER = "`" + RESIDENT_EXPORT_SPAN + "`"

# The journal range holds the two budget comparisons. Its two endpoints share
# one marker, and each endpoint's remainder is its own pinned line.
JOURNAL_RANGE_SPAN = "capsules/model-provider/src/journal.rs:391-397"
JOURNAL_RANGE_MARKER = "`" + JOURNAL_RANGE_SPAN + "`"

# The model-service range holds the create comment. Its two endpoints share
# one marker, and each endpoint's remainder is its own pinned line.
GATEWAY_RANGE_SPAN = (
    "elastos/crates/elastos-server/src/api/gateway_model_service.rs:1452-1454"
)
GATEWAY_RANGE_MARKER = "`" + GATEWAY_RANGE_SPAN + "`"

# The guest range holds the zeroed step budget. Its two endpoints share one
# marker, and each endpoint's remainder is its own pinned line.
GUEST_RANGE_SPAN = "examples/agent-host/src/lib.rs:471-476"
GUEST_RANGE_MARKER = "`" + GUEST_RANGE_SPAN + "`"

# The two resident-A3 claims the draft never makes. Each has its own refusal.
A3_MET_CLAIM = "A3 is met"
A3_GRANT_CLAIM = "ComponentProvider grants resident A3 credit"

# The draft indents a quotation by exactly four spaces.
DRAFT_INDENT = "    "


# One blob at one commit never changes, so one run reads each blob once. A
# citation and the quotations of the same file share this one read.
BLOBS = {}


@functools.lru_cache(maxsize=None)
def kept_files():
    """Return (commit, {path: text}) of the kept lines. Every line has its old number."""
    data = KEPT.read_bytes()
    if hashlib.sha256(data).hexdigest() != KEPT_SHA256:
        raise ValueError("the kept lines are not the lines of the pinned commit")
    first, _about, *rest = data.decode("utf-8").split("\n")[:-1]
    files = {}
    for line in rest:
        if line.startswith("== "):
            rel, count = line[3:].rsplit(" ", 1)
            files[rel] = [NOT_KEPT] * int(count)
        else:
            number, text = line.split("\t", 1)
            files[rel][int(number) - 1] = text
    commit = first.rsplit(" ", 1)[1].rstrip(".")
    return commit, {rel: "\n".join(lines) + "\n" for rel, lines in files.items()}


def read_file(root, rel, sha):
    """Return the bytes of REL at commit SHA, or None when it has no such blob.

    The pinned commit is the one revision a citation is judged against, so this
    reads the commit and never the worktree.
    """
    if sha is None:
        return None
    commit, files = kept_files()
    if sha == commit:
        return files[rel].encode("utf-8") if rel in files else None
    key = (str(root), sha, rel)
    if key in BLOBS:
        return BLOBS[key]
    try:
        result = subprocess.run(
            ["git", "-C", str(root), "cat-file", "blob", sha + ":" + rel],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
    except OSError:
        return None
    data = None if result.returncode != 0 else result.stdout
    BLOBS[key] = data
    return data


def decode_text(data):
    """Decode UTF-8. Raise UnicodeDecodeError on a bad byte."""
    return data.decode("utf-8")


def line_count(text):
    """Count lines. A trailing newline does not add an empty line."""
    return len(text.splitlines())


def has_function(text, name):
    """True when ``text`` defines ``fn name(`` or ``def name(``."""
    pattern = r"(?m)(?:^|\s)(?:fn|def) " + re.escape(name) + r"\("
    return re.search(pattern, text) is not None


def range_is_reversed(start, end):
    """True when line range START-END runs backwards."""
    return start > end


def worktree_root():
    """Repo root. This file lives at lab/bus-v2-proposal/check.py."""
    return Path(__file__).resolve().parents[2]


def load_draft(root):
    """Return the draft text, or None when the draft file is absent."""
    draft = Path(root) / DRAFT
    if not draft.is_file():
        return None
    # GitHub drops an initial UTF-8 BOM before parsing Markdown; keep later BOMs.
    return draft.read_text(encoding="utf-8-sig")


def _pin_lines(text):
    return [line for line in text.splitlines() if line.startswith("Pinned commit:")]


def pin_refusal(text):
    """Refuse a draft that does not pin exactly one commit."""
    pins = _pin_lines(text)
    if not pins:
        return "refuse: draft has no pinned commit"
    if len(pins) != 1 or PIN_LINE.fullmatch(pins[0]) is None:
        return "refuse: pinned commit is not one 40-hex commit"
    return None


def pin_sha(text):
    """Return the pinned 40-hex commit, or None when the pin is not one."""
    pins = _pin_lines(text)
    if len(pins) != 1:
        return None
    match = PIN_LINE.fullmatch(pins[0])
    if match is None:
        return None
    return match.group(1)


def commit_exists(root, sha):
    """True when SHA names the commit of the kept lines, or one in the git repo at ``root``."""
    if sha == kept_files()[0]:
        return True
    try:
        result = subprocess.run(
            ["git", "-C", str(root), "rev-parse", "--verify", "--quiet", sha + "^{commit}"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except OSError:
        return False
    return result.returncode == 0


def _markdown_lines(text):
    """Split only at Markdown line endings, preserving other Unicode spaces."""
    return re.split(r"\r\n?|\n", text)


def _spans(text, positions=False):
    """Parse CommonMark backtick runs once; optionally retain their offsets."""
    spans = []
    runs = list(re.finditer(r"`+", text))
    opener = 0
    while opener < len(runs):
        closer = opener + 1
        while closer < len(runs) and len(runs[closer].group()) != len(runs[opener].group()):
            closer += 1
        if closer == len(runs):
            opener += 1
            continue
        content = re.sub(r"\r\n?|\n", " ", text[runs[opener].end():runs[closer].start()])
        if content.startswith(" ") and content.endswith(" ") and not content.isspace():
            content = content[1:-1]
        spans.append((content, runs[opener].start(), runs[closer].end()))
        opener = closer + 1
    return spans if positions else [content for content, _, _ in spans]


def _pinned_lines(root, sha, rel):
    """Return every line of REL at commit SHA, or None when it is absent."""
    data = read_file(root, rel, sha)
    if data is None:
        return None
    try:
        text = decode_text(data)
    except UnicodeDecodeError:
        return None
    return text.splitlines()


def pinned_line(root, sha, rel, number):
    """Return line NUMBER of REL at commit SHA, or None when it is absent."""
    lines = _pinned_lines(root, sha, rel)
    if lines is None or number < 1 or number > len(lines):
        return None
    return lines[number - 1]


def _span_target(span):
    """Return the path and line number of SPAN."""
    rel, _, number = span.rpartition(":")
    return rel, int(number)


def citation_line(text, marker):
    """Return the 1-based draft line that holds MARKER, or None when absent."""
    for number, line in enumerate(text.splitlines(), 1):
        if marker in line:
            return number
    return None


def citation_has_no_block(text, marker):
    """True when the draft cites MARKER once and no indented block follows it.

    A marker the draft does not cite is not this rule: a short draft cites only
    a few spans, so an absent marker leaves the next target to run.
    """
    return text.count(marker) == 1 and not _remainders(text, marker)


def _remainders(text, marker):
    """Return the indented remainders after MARKER, in order."""
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if marker not in line:
            continue
        remainders = []
        for following in lines[index + 1:]:
            if not following:
                continue
            if not following.startswith(DRAFT_INDENT):
                break
            remainders.append(following[len(DRAFT_INDENT):])
        return remainders
    return []


def _quote_window(remainders, pinned_lines, number):
    """Return the index inside the best window that holds NUMBER, or None.

    A window is ``len(remainders)`` consecutive non-empty pinned lines. Only a
    window that holds NUMBER is scored, so a match elsewhere in the file cannot
    hide the cited line. The score is the count of remainders that equal their
    pinned line, and it may be 0. A tie keeps the smallest start line. The
    index is how many non-empty lines of the window stand before NUMBER.
    """
    nonempty = [(line, text) for line, text in enumerate(pinned_lines, 1) if text]
    width = len(remainders)
    if not width or width > len(nonempty):
        return None
    last = len(nonempty) - width
    # A window starting at START covers START to START + width - 1, so it holds
    # NUMBER only when START is between k - width + 1 and k, where k is the
    # index of NUMBER. Every start in that range holds it and no start outside
    # it does, so the range is scored in the same smallest-first order.
    numbers = [line for line, _ in nonempty]
    k = bisect.bisect_left(numbers, number)
    if k == len(nonempty) or numbers[k] != number:
        return None
    best = None
    best_score = None
    for start in range(max(0, k - width + 1), min(k, last) + 1):
        window = nonempty[start:start + width]
        score = sum(
            1
            for offset, (_, text) in enumerate(window)
            if quoted_line_matches(remainders[offset], text)
        )
        if best_score is None or score > best_score:
            best = start
            best_score = score
    if best is None:
        return None
    return sum(1 for line, _ in nonempty[best:best + width] if line < number)


def quote_for(remainders, pinned_lines, number):
    """Return the remainder that stands for line NUMBER, or None when none does."""
    if not remainders or pinned_lines is None:
        return None
    index = _quote_window(remainders, pinned_lines, number)
    if index is None:
        return None
    return remainders[index]


def _pin_of(text, root):
    """Return the pin SHA for TEXT, or the worktree draft pin when it has none."""
    sha = pin_sha(text)
    if sha is not None:
        return sha
    draft = load_draft(root)
    if draft is None:
        return None
    return pin_sha(draft)


def _pinned_quote(text, span, marker, root=None, sha=None, pinned=None):
    """Return the remainder that stands for SPAN, or None when none stands.

    PINNED is the pinned file's lines when the caller already read them.
    Otherwise this reads them through ``_pinned_lines`` at the draft pin, or at
    the worktree draft pin when TEXT carries none.
    """
    remainders = _remainders(text, marker)
    if not remainders:
        return None
    rel, number = _span_target(span)
    if pinned is None:
        if root is None:
            root = worktree_root()
        if sha is None:
            sha = _pin_of(text, root)
        pinned = _pinned_lines(root, sha, rel)
    return quote_for(remainders, pinned, number)


def owned_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the owned span, or None when absent."""
    return _pinned_quote(text, OWNED_SPAN, OWNED_MARKER, root, sha, pinned)


def next_owned_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the next owned span, or None."""
    return _pinned_quote(text, NEXT_SPAN, OWNED_MARKER, root, sha, pinned)


def marker_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the marker span, or None."""
    return _pinned_quote(text, MARKER_SPAN, MARKER_MARKER, root, sha, pinned)


def launching_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the launching span, or None."""
    return _pinned_quote(text, LAUNCHING_SPAN, LAUNCHING_MARKER, root, sha, pinned)


def asks_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the asks span, or None."""
    return _pinned_quote(text, ASKS_SPAN, ASKS_MARKER, root, sha, pinned)


def deny_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the deny span, or None."""
    return _pinned_quote(text, DENY_SPAN, DENY_MARKER, root, sha, pinned)


def mint_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the mint span, or None."""
    return _pinned_quote(text, MINT_SPAN, MINT_MARKER, root, sha, pinned)


def journal_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the journal span, or None."""
    return _pinned_quote(text, JOURNAL_SPAN, JOURNAL_MARKER, root, sha, pinned)


def grant_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the grant span, or None."""
    return _pinned_quote(text, GRANT_SPAN, GRANT_MARKER, root, sha, pinned)


def write_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the write span, or None."""
    return _pinned_quote(text, WRITE_SPAN, WRITE_MARKER, root, sha, pinned)


def read_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the read span, or None."""
    return _pinned_quote(text, READ_SPAN, READ_MARKER, root, sha, pinned)


def body_doc_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the body-doc span, or None."""
    return _pinned_quote(text, BODY_DOC_SPAN, BODY_DOC_MARKER, root, sha, pinned)


def create_only_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the create-only span, or None."""
    return _pinned_quote(text, CREATE_ONLY_SPAN, CREATE_ONLY_MARKER, root, sha, pinned)


def present_revision_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the present-revision span, or None."""
    return _pinned_quote(text, PRESENT_REVISION_SPAN, PRESENT_REVISION_MARKER, root, sha, pinned)


def append_condition_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the condition span, or None."""
    return _pinned_quote(text, APPEND_CONDITION_SPAN, APPEND_CONDITION_MARKER, root, sha, pinned)


def host_path_err_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the host-path span, or None."""
    return _pinned_quote(text, HOST_PATH_ERR_SPAN, HOST_PATH_ERR_MARKER, root, sha, pinned)


def held_err_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the held span, or None."""
    return _pinned_quote(text, HELD_ERR_SPAN, HELD_ERR_MARKER, root, sha, pinned)


def append_cap_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the cap span, or None."""
    return _pinned_quote(text, APPEND_CAP_SPAN, APPEND_CAP_MARKER, root, sha, pinned)


def append_call_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the call line, or None."""
    return _pinned_quote(text, APPEND_CALL_SPAN, APPEND_RANGE_MARKER, root, sha, pinned)


def outcome_held_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the held line, or None."""
    return _pinned_quote(text, OUTCOME_HELD_SPAN, APPEND_RANGE_MARKER, root, sha, pinned)


def write_invoke_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the invoke span, or None."""
    return _pinned_quote(text, WRITE_INVOKE_SPAN, WRITE_INVOKE_MARKER, root, sha, pinned)


def kind_read_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Read arm, or None."""
    return _pinned_quote(text, KIND_READ_SPAN, KIND_READ_MARKER, root, sha, pinned)


def kind_edit_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Edit arm, or None."""
    return _pinned_quote(text, KIND_EDIT_SPAN, KIND_EDIT_MARKER, root, sha, pinned)


def kind_restore_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Restore arm, or None."""
    return _pinned_quote(text, KIND_RESTORE_SPAN, KIND_RESTORE_MARKER, root, sha, pinned)


def kind_run_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Run arm, or None."""
    return _pinned_quote(text, KIND_RUN_SPAN, KIND_RUN_MARKER, root, sha, pinned)


def kind_hosted_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Hosted arm, or None."""
    return _pinned_quote(text, KIND_HOSTED_SPAN, KIND_HOSTED_MARKER, root, sha, pinned)


def kind_child_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Child arm, or None."""
    return _pinned_quote(text, KIND_CHILD_SPAN, KIND_CHILD_MARKER, root, sha, pinned)


def kind_init_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the Init arm, or None."""
    return _pinned_quote(text, KIND_INIT_SPAN, KIND_INIT_MARKER, root, sha, pinned)


def kind_append_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the JournalAppend arm, or None."""
    return _pinned_quote(text, KIND_APPEND_SPAN, KIND_APPEND_MARKER, root, sha, pinned)


def observe_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the observe span, or None."""
    return _pinned_quote(text, OBSERVE_SPAN, OBSERVE_MARKER, root, sha, pinned)


def revision_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the revision span, or None."""
    return _pinned_quote(text, REVISION_SPAN, REVISION_MARKER, root, sha, pinned)


def op_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the op span, or None."""
    return _pinned_quote(text, OP_SPAN, OP_MARKER, root, sha, pinned)


def no_process_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the no-process span, or None."""
    return _pinned_quote(text, NO_PROCESS_SPAN, NO_PROCESS_MARKER, root, sha, pinned)


def seat_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the seat span, or None."""
    return _pinned_quote(text, SEAT_SPAN, SEAT_MARKER, root, sha, pinned)


def no_write_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the no-write span, or None."""
    return _pinned_quote(text, NO_WRITE_SPAN, NO_WRITE_MARKER, root, sha, pinned)


def no_provider_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the no-provider span, or None."""
    return _pinned_quote(text, NO_PROVIDER_SPAN, NO_PROVIDER_MARKER, root, sha, pinned)


def parent_grant_doc_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the parent-grant doc, or None."""
    return _pinned_quote(text, CHILD_SPAN, CHILD_MARKER, root, sha, pinned)


def narrower_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the narrower call, or None."""
    return _pinned_quote(text, NARROWER_SPAN, NARROWER_MARKER, root, sha, pinned)


def child_grant_none_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the cleared grant, or None."""
    return _pinned_quote(text, CHILD_GRANT_NONE_SPAN, CHILD_GRANT_NONE_MARKER, root, sha, pinned)


def init_guard_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the host-path guard, or None."""
    return _pinned_quote(text, PROJECT_SPAN, PROJECT_MARKER, root, sha, pinned)


def project_resource_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the project resource, or None."""
    return _pinned_quote(text, PROJECT_RESOURCE_SPAN, PROJECT_RESOURCE_MARKER, root, sha, pinned)


def parent_compare_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the parent-grant compare, or None."""
    return _pinned_quote(text, AUTHORIZE_SPAN, AUTHORIZE_MARKER, root, sha, pinned)


def child_host_doc_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the child-host doc, or None."""
    return _pinned_quote(text, CHILD_HOST_DOC_SPAN, CHILD_HOST_DOC_MARKER, root, sha, pinned)


def empty_journal_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the empty-journal line, or None."""
    return _pinned_quote(text, EMPTY_JOURNAL_SPAN, EMPTY_JOURNAL_MARKER, root, sha, pinned)


def admit_system_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the admit-system line, or None."""
    return _pinned_quote(text, ADMIT_SYSTEM_SPAN, ADMIT_SYSTEM_MARKER, root, sha, pinned)


def inherited_err_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the inherited arm, or None."""
    return _pinned_quote(text, INHERITED_ERR_SPAN, INHERITED_ERR_MARKER, root, sha, pinned)


def grant_parent_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the grant-parent arm, or None."""
    return _pinned_quote(text, GRANT_PARENT_SPAN, GRANT_PARENT_MARKER, root, sha, pinned)


def cover_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the cover span, or None."""
    return _pinned_quote(text, COVER_SPAN, COVER_MARKER, root, sha, pinned)


def edit_start_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the range start, or None."""
    return _pinned_quote(text, EDIT_START_SPAN, EDIT_RANGE_MARKER, root, sha, pinned)


def edit_end_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the range end, or None."""
    return _pinned_quote(text, EDIT_END_SPAN, EDIT_RANGE_MARKER, root, sha, pinned)


def request_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the request span, or None."""
    return _pinned_quote(text, REQUEST_SPAN, REQUEST_MARKER, root, sha, pinned)


def is_write_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the is-write span, or None."""
    return _pinned_quote(text, IS_WRITE_SPAN, IS_WRITE_MARKER, root, sha, pinned)


def scheme_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the scheme span, or None."""
    return _pinned_quote(text, SCHEME_SPAN, SCHEME_MARKER, root, sha, pinned)


def read_action_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the read action, or None."""
    return _pinned_quote(text, READ_ACTION_SPAN, READ_ACTION_MARKER, root, sha, pinned)


def write_action_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the write action, or None."""
    return _pinned_quote(text, WRITE_ACTION_SPAN, WRITE_ACTION_MARKER, root, sha, pinned)


def default_action_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the default action, or None."""
    return _pinned_quote(text, DEFAULT_ACTION_SPAN, DEFAULT_ACTION_MARKER, root, sha, pinned)


def resident_run_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the activation removal, or None."""
    return _pinned_quote(text, RESIDENT_RUN_SPAN, RESIDENT_RUN_MARKER, root, sha, pinned)


def resident_stop_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the stop contract error, or None."""
    return _pinned_quote(text, RESIDENT_STOP_SPAN, RESIDENT_STOP_MARKER, root, sha, pinned)


def resident_export_quote(text, root=None, sha=None, pinned=None):
    """Return the quotation that stands for the lifecycle export, or None."""
    return _pinned_quote(text, RESIDENT_EXPORT_SPAN, RESIDENT_EXPORT_MARKER, root, sha, pinned)


# The only target list: one entry per line decision, in source order. A range's
# two endpoints share one marker. The quoter name is looked up at call time so a
# test can plant a neighbouring remainder through the production path.
QUOTE_TARGETS = (
    (OBSERVE_SPAN, OBSERVE_MARKER, "observe_quote"),
    (EDIT_START_SPAN, EDIT_RANGE_MARKER, "edit_start_quote"),
    (EDIT_END_SPAN, EDIT_RANGE_MARKER, "edit_end_quote"),
    (REQUEST_SPAN, REQUEST_MARKER, "request_quote"),
    (REVISION_SPAN, REVISION_MARKER, "revision_quote"),
    (OP_SPAN, OP_MARKER, "op_quote"),
    (NO_PROCESS_SPAN, NO_PROCESS_MARKER, "no_process_quote"),
    (SEAT_SPAN, SEAT_MARKER, "seat_quote"),
    (IS_WRITE_SPAN, IS_WRITE_MARKER, "is_write_quote"),
    (NO_WRITE_SPAN, NO_WRITE_MARKER, "no_write_quote"),
    (NO_PROVIDER_SPAN, NO_PROVIDER_MARKER, "no_provider_quote"),
    (CHILD_SPAN, CHILD_MARKER, "parent_grant_doc_quote"),
    (NARROWER_SPAN, NARROWER_MARKER, "narrower_quote"),
    (CHILD_GRANT_NONE_SPAN, CHILD_GRANT_NONE_MARKER, "child_grant_none_quote"),
    (PROJECT_SPAN, PROJECT_MARKER, "init_guard_quote"),
    (PROJECT_RESOURCE_SPAN, PROJECT_RESOURCE_MARKER, "project_resource_quote"),
    (AUTHORIZE_SPAN, AUTHORIZE_MARKER, "parent_compare_quote"),
    (CHILD_HOST_DOC_SPAN, CHILD_HOST_DOC_MARKER, "child_host_doc_quote"),
    (EMPTY_JOURNAL_SPAN, EMPTY_JOURNAL_MARKER, "empty_journal_quote"),
    (ADMIT_SYSTEM_SPAN, ADMIT_SYSTEM_MARKER, "admit_system_quote"),
    (INHERITED_ERR_SPAN, INHERITED_ERR_MARKER, "inherited_err_quote"),
    (GRANT_PARENT_SPAN, GRANT_PARENT_MARKER, "grant_parent_quote"),
    (DENY_SPAN, DENY_MARKER, "deny_quote"),
    (MINT_SPAN, MINT_MARKER, "mint_quote"),
    (OWNED_SPAN, OWNED_MARKER, "owned_quote"),
    (NEXT_SPAN, OWNED_MARKER, "next_owned_quote"),
    (JOURNAL_SPAN, JOURNAL_MARKER, "journal_quote"),
    (GRANT_SPAN, GRANT_MARKER, "grant_quote"),
    (WRITE_SPAN, WRITE_MARKER, "write_quote"),
    (READ_SPAN, READ_MARKER, "read_quote"),
    (APPEND_CONDITION_SPAN, APPEND_CONDITION_MARKER, "append_condition_quote"),
    (HOST_PATH_ERR_SPAN, HOST_PATH_ERR_MARKER, "host_path_err_quote"),
    (HELD_ERR_SPAN, HELD_ERR_MARKER, "held_err_quote"),
    (BODY_DOC_SPAN, BODY_DOC_MARKER, "body_doc_quote"),
    (CREATE_ONLY_SPAN, CREATE_ONLY_MARKER, "create_only_quote"),
    (PRESENT_REVISION_SPAN, PRESENT_REVISION_MARKER, "present_revision_quote"),
    (APPEND_CAP_SPAN, APPEND_CAP_MARKER, "append_cap_quote"),
    (APPEND_CALL_SPAN, APPEND_RANGE_MARKER, "append_call_quote"),
    (OUTCOME_HELD_SPAN, APPEND_RANGE_MARKER, "outcome_held_quote"),
    (WRITE_INVOKE_SPAN, WRITE_INVOKE_MARKER, "write_invoke_quote"),
    (ASKS_SPAN, ASKS_MARKER, "asks_quote"),
    (MARKER_SPAN, MARKER_MARKER, "marker_quote"),
    (LAUNCHING_SPAN, LAUNCHING_MARKER, "launching_quote"),
    (KIND_READ_SPAN, KIND_READ_MARKER, "kind_read_quote"),
    (KIND_EDIT_SPAN, KIND_EDIT_MARKER, "kind_edit_quote"),
    (KIND_RUN_SPAN, KIND_RUN_MARKER, "kind_run_quote"),
    (KIND_RESTORE_SPAN, KIND_RESTORE_MARKER, "kind_restore_quote"),
    (KIND_HOSTED_SPAN, KIND_HOSTED_MARKER, "kind_hosted_quote"),
    (KIND_CHILD_SPAN, KIND_CHILD_MARKER, "kind_child_quote"),
    (KIND_INIT_SPAN, KIND_INIT_MARKER, "kind_init_quote"),
    (KIND_APPEND_SPAN, KIND_APPEND_MARKER, "kind_append_quote"),
    (COVER_SPAN, COVER_MARKER, "cover_quote"),
    (SCHEME_SPAN, SCHEME_MARKER, "scheme_quote"),
    (READ_ACTION_SPAN, READ_ACTION_MARKER, "read_action_quote"),
    (WRITE_ACTION_SPAN, WRITE_ACTION_MARKER, "write_action_quote"),
    (DEFAULT_ACTION_SPAN, DEFAULT_ACTION_MARKER, "default_action_quote"),
    (RESIDENT_RUN_SPAN, RESIDENT_RUN_MARKER, "resident_run_quote"),
    (RESIDENT_STOP_SPAN, RESIDENT_STOP_MARKER, "resident_stop_quote"),
    (RESIDENT_EXPORT_SPAN, RESIDENT_EXPORT_MARKER, "resident_export_quote"),
    # The 56 aligned entries this task adds, in draft order. Each reads its own
    # span through the shared window rule. A range's two endpoints share one
    # marker and stand first endpoint then second endpoint.
    ("elastos/crates/elastos-server/src/resource_bridge.rs:814", "`elastos/crates/elastos-server/src/resource_bridge.rs:814`", None),
    ("lab/capsule-identity/src/lib.rs:1425", "`lab/capsule-identity/src/lib.rs:1425`", None),
    ("lab/capsule-identity/README.md:946", "`lab/capsule-identity/README.md:946`", None),
    ("elastos/crates/elastos-compute/src/providers/component.rs:350", "`elastos/crates/elastos-compute/src/providers/component.rs:350`", None),
    ("capsules/model-provider/src/adapters.rs:58", "`capsules/model-provider/src/adapters.rs:58`", None),
    ("elastos/crates/elastos-server/src/api/gateway_model_service.rs:1", "`elastos/crates/elastos-server/src/api/gateway_model_service.rs:1`", None),
    ("elastos/crates/elastos-server/src/api/gateway_model_service.rs:4", "`elastos/crates/elastos-server/src/api/gateway_model_service.rs:4`", None),
    ("examples/agent-host/src/lib.rs:471", GUEST_RANGE_MARKER, None),
    ("examples/agent-host/src/lib.rs:476", GUEST_RANGE_MARKER, None),
    ("examples/agent-host/src/lib.rs:532", "`examples/agent-host/src/lib.rs:532`", None),
    ("examples/agent-host/src/lib.rs:754", "`examples/agent-host/src/lib.rs:754`", None),
    ("capsules/model-provider/src/journal.rs:391", JOURNAL_RANGE_MARKER, None),
    ("capsules/model-provider/src/journal.rs:397", JOURNAL_RANGE_MARKER, None),
    ("capsules/model-provider/src/journal.rs:921", "`capsules/model-provider/src/journal.rs:921`", None),
    ("capsules/model-provider/src/state.rs:530", "`capsules/model-provider/src/state.rs:530`", None),
    ("capsules/model-provider/src/state.rs:609", "`capsules/model-provider/src/state.rs:609`", None),
    ("capsules/model-provider/src/contract.rs:134", "`capsules/model-provider/src/contract.rs:134`", None),
    ("elastos/crates/elastos-server/src/api/gateway_model_service.rs:355", "`elastos/crates/elastos-server/src/api/gateway_model_service.rs:355`", None),
    ("elastos/crates/elastos-server/src/api/gateway_model_service.rs:1452", GATEWAY_RANGE_MARKER, None),
    ("elastos/crates/elastos-server/src/api/gateway_model_service.rs:1454", GATEWAY_RANGE_MARKER, None),
    ("examples/agent-host/capsule.json:15", "`examples/agent-host/capsule.json:15`", None),
    ("examples/agent-host/capsule.json:16", "`examples/agent-host/capsule.json:16`", None),
    ("examples/agent-host/capsule.json:17", "`examples/agent-host/capsule.json:17`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:422", "`elastos/crates/elastos-server/src/provider_resource.rs:422`", None),
    ("examples/agent-host/capsule.json:18", "`examples/agent-host/capsule.json:18`", None),
    ("examples/agent-host/capsule.json:19", "`examples/agent-host/capsule.json:19`", None),
    ("examples/agent-host/capsule.json:20", "`examples/agent-host/capsule.json:20`", None),
    ("elastos/crates/elastos-compute/src/exec_vm.rs:43", "`elastos/crates/elastos-compute/src/exec_vm.rs:43`", None),
    ("elastos/crates/elastos-compute/src/exec_vm.rs:49", "`elastos/crates/elastos-compute/src/exec_vm.rs:49`", None),
    ("elastos/crates/elastos-compute/src/exec_vm.rs:130", "`elastos/crates/elastos-compute/src/exec_vm.rs:130`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:174", "`elastos/crates/elastos-server/src/provider_resource.rs:174`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:176", "`elastos/crates/elastos-server/src/provider_resource.rs:176`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:163", "`elastos/crates/elastos-server/src/provider_resource.rs:163`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:164", "`elastos/crates/elastos-server/src/provider_resource.rs:164`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:165", "`elastos/crates/elastos-server/src/provider_resource.rs:165`", None),
    ("examples/agent-host/capsule.json:21", "`examples/agent-host/capsule.json:21`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:379", "`elastos/crates/elastos-server/src/provider_resource.rs:379`", None),
    ("elastos/crates/elastos-server/src/provider_resource.rs:382", "`elastos/crates/elastos-server/src/provider_resource.rs:382`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:696", "`elastos/crates/elastos-server/src/resource_bridge.rs:696`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:697", "`elastos/crates/elastos-server/src/resource_bridge.rs:697`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:698", "`elastos/crates/elastos-server/src/resource_bridge.rs:698`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:699", "`elastos/crates/elastos-server/src/resource_bridge.rs:699`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:570", "`elastos/crates/elastos-server/src/resource_bridge.rs:570`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:571", "`elastos/crates/elastos-server/src/resource_bridge.rs:571`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:582", "`elastos/crates/elastos-server/src/resource_bridge.rs:582`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:583", "`elastos/crates/elastos-server/src/resource_bridge.rs:583`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:603", "`elastos/crates/elastos-server/src/resource_bridge.rs:603`", None),
    ("elastos/crates/elastos-server/src/resource_bridge.rs:606", "`elastos/crates/elastos-server/src/resource_bridge.rs:606`", None),
    ("lab/grant-binding/README.md:12", "`lab/grant-binding/README.md:12`", None),
    ("docs/AGENT_ARCHITECTURE.md:19", "`docs/AGENT_ARCHITECTURE.md:19`", None),
    ("docs/AGENT_ARCHITECTURE.md:21", "`docs/AGENT_ARCHITECTURE.md:21`", None),
    ("docs/AGENT_ARCHITECTURE.md:24", "`docs/AGENT_ARCHITECTURE.md:24`", None),
    ("docs/AGENT_ARCHITECTURE.md:332", "`docs/AGENT_ARCHITECTURE.md:332`", None),
    ("lab/grant-binding/src/lib.rs:280", "`lab/grant-binding/src/lib.rs:280`", None),
    ("lab/grant-binding/src/lib.rs:23", "`lab/grant-binding/src/lib.rs:23`", None),
    ("lab/grant-binding/src/lib.rs:25", "`lab/grant-binding/src/lib.rs:25`", None),
)


def quoted_line_matches(quoted, source):
    """True only when the quotation equals the pinned source line."""
    return quoted == source


def _target_quotation(text, target, root, sha):
    """Return the quotation for TARGET.

    A target with a named selector reads through that selector. A target with
    no selector reads its own span at its own marker through ``_pinned_quote``,
    which is the same window rule and the same equality decision.
    """
    span, marker, quoter = target
    if quoter is None:
        return _pinned_quote(text, span, marker, root, sha)
    return globals()[quoter](text, root, sha)


def _quote_refusal(root, text, sha, target, refused_spans=frozenset()):
    """Return the refusal for one target, or None when it matches or is absent.

    The pin already refused this citation, or the marker it reads, with a
    structural reason: one citation has one reason, so no quote refusal runs.
    The marker stands once with no indented block under it: the citation has no
    quoted block, refused with its draft line before the line read. The draft
    does not cite MARKER: no refusal, and the next target runs. The marker is
    not one line: refused before the line read. The pinned line is
    absent, or no window holds the cited line: the quotation is not in the pin.
    The comparison fails, including a zero score: the quotation does not match.
    """
    span, marker, quoter = target
    if span in refused_spans or marker.strip("`") in refused_spans:
        return None
    if text.count(marker) > 1:
        return "refuse: quoted line is not one line: " + marker.strip("`")
    if citation_has_no_block(text, marker):
        return "refuse: citation %s at line %s has no quoted block" % (
            marker.strip("`"),
            citation_line(text, marker),
        )
    if not _remainders(text, marker):
        return None
    rel, number = _span_target(span)
    source = pinned_line(root, sha, rel, number)
    quoted = _target_quotation(text, target, root, sha)
    if quoted is None or source is None:
        return "refuse: quoted line is not in the pinned commit: " + span
    if not quoted_line_matches(quoted, source):
        return "refuse: quoted line does not match " + span
    return None


def _quote_refusals(root, text, sha, refused_spans=frozenset()):
    """Return at most one quote refusal, walking QUOTE_TARGETS in source order."""
    for target in QUOTE_TARGETS:
        reason = _quote_refusal(root, text, sha, target, refused_spans)
        if reason is not None:
            return [reason]
    return []


def a3_claim_refusals(text):
    """Return one refusal per claim that closes resident A3, each its own line."""
    refusals = []
    if A3_MET_CLAIM in text:
        refusals.append("refuse: draft says " + A3_MET_CLAIM)
    if A3_GRANT_CLAIM in text:
        refusals.append("refuse: draft says " + A3_GRANT_CLAIM)
    return refusals


FENCE, COMMENT, HEADING_KIND, TEXT = "fence", "comment", "heading", "text"
HEADING = re.compile(r" {0,3}(#{1,6})(?=[ \t]|$)[ \t]*(.*?)[ \t]*$")


def _heading(line):
    """Return (level, text) for an ATX heading indented 0-3, else None."""
    match = HEADING.match(line)
    if match is None:
        return None
    return len(match.group(1)), match.group(2)


def classify_lines(lines):
    """Classify raw lines, then expose visible text without changing their roles.

    An open fence reads only its closer. Otherwise an open comment reads only
    through its closer, and owns that whole line. Only neutral lines can open
    a fence or become a heading; comment markers in a fence are literal text.
    Inline comments must close on their own line or classification is refused.
    A comment that closes and reopens on one line is refused as ambiguous.
    """
    records = []
    fence = None
    comment = False
    for number, line in enumerate(lines, 1):
        stripped = line.lstrip()
        if (line.lstrip(" \t") != stripped
                and stripped.startswith(("```", "~~~", "#", "<!--", "propose:"))):
            raise ValueError(
                "refuse: non-ASCII whitespace before a block marker on line %d"
                % number
            )
        width = sum(4 if char == "\t" else 1
                    for char in line[:len(line) - len(line.lstrip(" \t"))])
        if fence is not None:
            fence = fence if width > 3 else _fence_after(line, fence)
            records.append((FENCE, None, ""))
            continue
        if (comment or width <= 3) and re.search(r"-->.*<!--", line):
            raise ValueError("refuse: comment closes and reopens on line %d" % number)
        if comment:
            comment = "-->" not in line
            records.append((COMMENT, None, ""))
            continue
        fence = None if width > 3 else _fence_after(line, None)
        if fence is not None:
            records.append((FENCE, None, ""))
            continue
        if width > 3:
            records.append((TEXT, None, line))
            continue
        _, text, comment = _visible(line, False)
        block_comment = line.lstrip(" ").startswith("<!--")
        if block_comment:
            comment = "-->" not in line
        elif comment:
            raise ValueError("refuse: unclosed inline HTML comment at line %d" % number)
        # Raw syntax owns the role; comment removal only supplies visible text.
        heading = _heading(text) if _heading(line) is not None else None
        if block_comment:
            records.append((COMMENT, None, ""))
        elif heading is not None:
            records.append((HEADING_KIND, heading[0], heading[1]))
        else:
            records.append((TEXT, None, text))
    return records


def _headings(lines):
    """Yield each heading's index and (level, text) from the classifier."""
    for index, (kind, level, text) in enumerate(classify_lines(lines)):
        if kind == HEADING_KIND:
            yield index, (level, text)


def section_0_bounds(lines):
    """Return the start and end indexes of section 0, or None when it is absent."""
    start = None
    for index, (level, text) in _headings(lines):
        if start is None:
            if level == 2 and text == SECTION_0[3:]:
                start = index
        elif level <= 2:
            return start, index
    if start is None:
        return None
    return start, len(lines)


def _fence_after(line, fence):
    """Return the fence still open after this line: (char, count) or None."""
    # CommonMark allows only ASCII spaces and tabs around a closing fence.
    stripped = line.strip(" \t")
    if fence is None:
        for char in ("`", "~"):
            if stripped.startswith(char * 3):
                count = len(stripped) - len(stripped.lstrip(char))
                if char == "`" and "`" in stripped[count:]:
                    return None
                return char, count
        return None
    char, count = fence
    if len(stripped) >= count and stripped == char * len(stripped):
        return None
    return fence


def _has_value(text):
    """True when TEXT holds a letter or digit outside category Cf."""
    for char in text:
        category = unicodedata.category(char)
        if category != "Cf" and category[0] in "LN":
            return True
    return False


def _visible(line, comment):
    """Return (starts inside, visible text, comment), masking hidden columns."""
    pieces = []
    inside = comment
    index = 0
    while index < len(line):
        if comment:
            found = line.find("-->", index)
            if found < 0:
                pieces.append(" " * (len(line) - index))
                break
            pieces.append(" " * (found + 3 - index))
            comment = False
            index = found + 3
        else:
            found = line.find("<!--", index)
            if found < 0:
                pieces.append(line[index:])
                break
            pieces.append(line[index:found])
            pieces.append(" " * 4)
            comment = True
            index = found + 4
    return inside, "".join(pieces), comment


def _empty_fields(line):
    """Return, in label order, the fields of LINE that hold no value."""
    positions = []
    for part in PROPOSE_PARTS:
        start = 0
        while True:
            found = line.find(part, start)
            if found < 0:
                break
            positions.append((found, part))
            start = found + len(part)
    positions.sort()
    empty = set(PROPOSE_PARTS) - set(part for _, part in positions)
    for index, (found, part) in enumerate(positions):
        stop = positions[index + 1][0] if index + 1 < len(positions) else len(line)
        if not _has_value(line[found + len(part):stop]):
            empty.add(part)
    return [part for part in PROPOSE_PARTS if part in empty]


def _section_0_line_refusals(lines, records, start, end):
    """Accept blank lines, ATX section/group headings, the introduction,
    left-margin proposals and evidence pointers. There are no continuations.
    Raw lines own admission; HTML and hidden lines are outside this grammar.
    """
    allowed = re.compile(
        r"(?:[ \t]*| {0,3}##[ \t]+0\. What this proposes[ \t]*"
        r"| {0,3}###[ \t]+(?:" + PROPOSE_GROUPS + r")\. .*"
        r"|This section states each core-call proposal once; section 7 holds its evidence\."
        r"|propose:.*|Evidence: section 7, (?:" + PROPOSE_GROUPS + r")\.)"
    )
    return [
        ("refuse: unsupported section 0 line at line %d: %r; section 0 allows: "
         "blank, its heading, group headings, the introduction, propose:, Evidence: section 7")
        % (index + 1, lines[index])
        + ("; character U+%04X" % ord(bad) if bad else "")
        for index in range(start, end)
        for bad in [next((char for char in re.sub(r"^ {0,3}#{2,3}[ \t]+", "", lines[index])
                          if SECTION_0_CHAR.fullmatch(char) is None), None)]
        if records[index][0] in (FENCE, COMMENT)
        or allowed.fullmatch(lines[index]) is None
        or (PROPOSE_LINE.search(lines[index]) and not lines[index].startswith(PROPOSE))
        or bad
    ]


def proposal_refusals(text):
    """Return one refusal per missing section, incomplete call or stray proposal.

    Section 0 sits before section 1 and holds one complete propose line for
    each of the six named core calls, under the heading of its group. Only a
    line at the left margin outside a fence and outside an HTML comment is a
    proposal; a line in a fence, in a comment or indented as code is refused by
    its own reason, and a propose line outside section 0 is refused.
    """
    # Preserve Unicode whitespace within a Markdown line for the refusal guard.
    lines = _markdown_lines(text)
    try:
        records = classify_lines(lines)
    except ValueError as error:
        return [str(error)]
    html = [
        "refuse: HTML block start at line %d: %r" % (index + 1, lines[index])
        for index, (kind, _, _) in enumerate(records)
        if kind not in (FENCE, COMMENT) and re.match(r" {0,3}<[A-Za-z/?!]", lines[index])
    ]
    if html:
        return html
    bounds = section_0_bounds(lines)
    if bounds is None:
        return ["refuse: draft has no section 0"]
    start, end = bounds
    refusals = ["refuse: HTML before section 0 at line %d" % (index + 1)
                for index in range(start) if "<" in lines[index]]
    for index, (_, text) in _headings(lines):
        if text == SECTION_1[3:]:
            if index < start:
                refusals.append("refuse: section 0 is not before section 1")
            break
    names = {group: set() for group, _ in PROPOSE_CALLS}
    proposed = set()
    group = None
    for index, (kind, level, text) in enumerate(records):
        line = lines[index]
        if kind == HEADING_KIND:
            found = PROPOSE_GROUP.match(text)
            if found is not None and level == 3 and start <= index < end:
                group = found.group(1)
        found = PROPOSE_LINE.search(line)
        if found is None:
            continue
        number = index + 1
        if kind == FENCE:
            refusals.append(
                "refuse: propose line at line %d is in a fenced code block"
                % number
            )
            continue
        if kind == COMMENT or (
            len(PROPOSE_LINE.findall(line)) > len(PROPOSE_LINE.findall(text))
        ):
            refusals.append(
                "refuse: propose line at line %d is in an HTML comment" % number
            )
            continue
        if line.startswith("\t") or len(line) - len(line.lstrip(" \t")) >= 4:
            refusals.append(
                "refuse: propose line at line %d is indented as code" % number
            )
            continue
        if not start <= index < end:
            refusals.append(
                "refuse: propose line outside section 0 at line %d" % number
            )
            continue
        parsed = text.strip()
        name = PROPOSE_NAME.search(parsed)
        missing = _empty_fields(parsed)
        body = parsed[PROPOSE_LINE.search(parsed).end():]
        labels = [body.find(part) for part in PROPOSE_PARTS if part in body]
        preamble = body[:min(labels)] if labels else body
        if not _has_value(preamble) and len(missing) < len(PROPOSE_PARTS):
            missing.append("the proposal text")
        if name is None and "Name:" not in missing:
            missing.append("Name:")
        if missing:
            refusals.append(
                "refuse: propose line at line %d is not a proposal (missing %s)"
                % (number, ", ".join(missing))
            )
            continue
        if name is not None and group in names:
            proposed.add(group)
            names[group].add(name.group(1).strip().casefold())
    for name in PROPOSE_REQUIRED:
        if name not in proposed:
            refusals.append("refuse: section 0 has no propose line for " + name)
    for group, call in PROPOSE_CALLS:
        if call.casefold() not in names[group]:
            refusals.append(
                "refuse: section 0 has no proposal named "
                + call
                + " under "
                + group
            )
    # Preserve the established named refusals before reporting grammar errors.
    return refusals or _section_0_line_refusals(lines, records, start, end)


def _past_end(number, rel, count):
    return "refuse: line %s is past the end of %s (%s lines)" % (number, rel, count)


def _refusal(root, match, sha):
    """Return the structural refusal for one citation at commit SHA.

    A path, a UTF-8 read, a line bound and a function name all read the pinned
    commit, so one draft is judged against one revision.
    """
    rel = match.group("path")
    data = read_file(root, rel, sha)
    if data is None:
        return "refuse: path does not exist: " + rel
    try:
        text = decode_text(data)
    except UnicodeDecodeError:
        return "refuse: path is not utf-8 text: " + rel
    func = match.group("func")
    if func is not None:
        if not has_function(text, func):
            return "refuse: function " + func + " is not in " + rel
        return None
    start = int(match.group("start"))
    end_text = match.group("end")
    end = None if end_text is None else int(end_text)
    if end is not None and range_is_reversed(start, end):
        return "refuse: line range %s-%s is reversed in %s" % (start, end, rel)
    count = line_count(text)
    if end is None:
        if start > count:
            return _past_end(start, rel, count)
        return None
    if end > count:
        return _past_end(end, rel, count)
    if start > count:
        return _past_end(start, rel, count)
    return None


def pin_allows_structural_reads(pin_reason, pinned):
    """True only when the pin names a commit, so one revision is read.

    A missing pin, a bad pin line and an unknown pin each name no revision, so
    they stay the only refusal and the structural reads do not run.
    """
    return pin_reason is None and pinned


def _indent_width(line):
    """Return the column width of LINE's leading spaces and tabs."""
    return sum(
        4 if char == "\t" else 1
        for char in line[:len(line) - len(line.lstrip(" \t"))]
    )


def _file_name(span):
    """True when SPAN is a file name with a known extension."""
    if FILE_NAME.fullmatch(span) is None:
        return False
    return span.rsplit(".", 1)[1] in FILE_EXTENSIONS


def code_shaped(span):
    """True when SPAN looks like code rather than one identifier or file name."""
    if any(mark in span for mark in CODE_MARKS) or SPACED_OPERATOR.search(span):
        return True
    if _file_name(span):
        return False
    if DOTTED_CHAIN.fullmatch(span) is not None:
        return True
    return span in CODE_WORDS or (bool(re.search(r"\s", span))
                                  and CODE_KEYWORD.search(span) is not None)


def _document_spans(text):
    """Parse visible prose once, keeping each span's first and last line.

    Fences, comments, headings and indented source quotes end a prose run.
    Inline comments retain their columns as spaces. Neither citation checking
    nor the code-shape rule can see a different set of backtick pairs.
    """
    lines = _markdown_lines(text)
    records = classify_lines(lines)
    found = []
    run = []
    first_line = 0

    def flush():
        if not run:
            return
        prose = "\n".join(run)
        newlines = [match.start() for match in re.finditer("\n", prose)]
        for content, start, end in _spans(prose, positions=True):
            found.append((content, first_line + bisect.bisect_left(newlines, start),
                          first_line + bisect.bisect_left(newlines, end - 1)))
        run.clear()

    for number, ((kind, _, visible), line) in enumerate(zip(records, lines), 1):
        if kind == TEXT and visible.strip() and _indent_width(line) <= 3:
            if not run:
                first_line = number
            run.append(visible)
        else:
            flush()
    flush()
    return found


def code_span_refusals(text, spans=None):
    """Return one refusal per code-shaped prose span with no line citation.

    A prose span holds its own evidence: a path:line citation on any line that
    it occupies supports it. An indented line quotes source and
    is not prose, a fence and an HTML comment hold no prose, and a heading is
    not checked. A plain identifier and a file name are not code-shaped.
    """
    if spans is None:
        try:
            spans = _document_spans(text)
        except ValueError:
            # The structural refusal owns a malformed draft; proposal_refusals
            # reports that one reason.
            return []
    citations = {line for span, first, last in spans
                 if (match := CITATION.fullmatch(span)) and match.group("start")
                 for line in range(first, last + 1)}
    refusals = []
    for span, first, last in spans:
        if any(line in citations for line in range(first, last + 1)):
            continue
        match = CITATION.fullmatch(span)
        if (match is None or match.group("start") is None) and code_shaped(span):
            refusals.append(
                "refuse: line %d has a code-shaped span and no path:line "
                "citation: `%s`" % (first, span)
            )
    return refusals


def problems(root):
    """Return one refusal per bad pin, citation or section 0 rule, pin first.

    A bad pin, a bad pin line or an unknown pin is the only refusal of its own,
    because no revision is named to read. The structural reads run only once
    the pin names a commit, and they read that commit. The section 0 rules read
    the draft alone, so they run even when the pin does not name a commit.
    """
    text = load_draft(root)
    if text is None:
        return ["refuse: proposal is absent"]
    refusals = []
    pin_reason = pin_refusal(text)
    sha = None
    pinned = False
    if pin_reason is not None:
        refusals.append(pin_reason)
    else:
        sha = pin_sha(text)
        pinned = sha is not None and commit_exists(root, sha)
        if sha is not None and not pinned:
            refusals.append("refuse: pinned commit is not a commit: " + sha)
    if pin_allows_structural_reads(pin_reason, pinned):
        refused_spans = set()
        try:
            spans = _document_spans(text)
        except ValueError:
            spans = []  # proposal_refusals owns the malformed-line refusal.
        for span, _, _ in spans:
            match = CITATION.fullmatch(span)
            if match is None:
                # Deliberate: only recognized backtick locations are checked.
                continue
            reason = _refusal(root, match, sha)
            if reason is not None:
                refusals.append(reason)
                refused_spans.add(span)
        refusals.extend(code_span_refusals(text, spans))
        refusals.extend(_quote_refusals(root, text, sha, refused_spans))
        refusals.extend(a3_claim_refusals(text))
    refusals.extend(proposal_refusals(text))
    return refusals


def main():
    """Check this worktree. Return 1 when a refusal is printed."""
    root = worktree_root()
    found = problems(root)
    for line in found:
        print(line)
    if found:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
