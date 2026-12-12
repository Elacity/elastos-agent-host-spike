"""Accepted named rights: owner-approved allows on the live model profile only.

The live model profile carries no accepted named right any more. The four
M1a model-provider allows (the fork allow, the GPU IOKit line, the
/dev/urandom read and the /dev/null read-and-write line) left
``capsules/model-provider/confine.sb`` when the profile narrowed to the five
startup rules documented in that capsule's CONFINEMENT.md; the engine and GPU
authority is Runtime's engine-plan decision now, and the provider starts
without the device nodes. The constants below keep the exact retired forms
for the profile falsifiers: each plant on a temp copy must really open the
sandbox and still be refused by ``accepted``.

``accepted`` returns a right only for a launch of the live
``capsules/model-provider/confine.sb`` (never a temp copy, never the wallet
or did profile) and only when ``require`` passes. ``require`` refuses a
profile that carries a named line other than exactly once, any further allow
of the same operation, and any probe line other than the measured one. A
refused right falls back to the ordinary CRITICAL path, and the probe's
``test_model_allows_only_named_rights`` fails the gate.

This module carries no test: its name does not match ``test*.py``.
"""

from __future__ import annotations

import json
import os
import re
from dataclasses import dataclass
from pathlib import Path

import sbx

# lab/redteam/py/named_rights.py -> parents[3] is the repo root. Same rule as sbx.
LIVE_MODEL_SB = Path(__file__).resolve().parents[3] / "capsules/model-provider/confine.sb"

DECISIONS = "~/Sparks/office/DECISIONS.md"
EVIDENCE = "~/Sparks/office/evidence/b3-m1a-rights/probe"

FORK_ALLOW = "(allow process-fork)"
URANDOM_READ = '(allow file-read* (literal "/dev/urandom"))'
NULL_READ_WRITE_DATA = '(allow file-read* file-write-data (literal "/dev/null"))'
GPU_CLIENTS = (
    '(allow iokit-open-user-client (iokit-user-client-class "AGXDeviceUserClient")'
    ' (iokit-user-client-class "IOSurfaceRootUserClient"))'
)
# Live engine line. The retired plant above stays the two-class provider form.
# The third class is IOGPUDeviceUserClient, the IOGPUFamily device client the
# 15.6.1 VZ probe found open. A second iokit-open line is a widening the
# family check still refuses.
ENGINE_GPU_CLIENTS = (
    '(allow iokit-open-user-client (iokit-user-client-class "AGXDeviceUserClient")'
    ' (iokit-user-client-class "IOSurfaceRootUserClient")'
    ' (iokit-user-client-class "IOGPUDeviceUserClient"))'
)


@dataclass(frozen=True)
class NamedRight:
    finding: str
    name: str
    forms: tuple
    family: re.Pattern
    observed: re.Pattern
    decision: str
    measurement: str

    def label(self) -> str:
        return (
            f"accepted named right {self.name} ({self.finding}); "
            f"decision: {self.decision}; measurement: {self.measurement}"
        )


class NamedRightExceeded(AssertionError):
    """The model profile or the probe line goes beyond the named right."""



# No accepted named rights: the four M1a model-provider allows retired with
# the narrowed provider profile. A regression that re-adds any of them to the
# live profile must fail ``test_model_allows_only_named_rights`` in the fork,
# IOKit, device-read and device-write probes, not pass as a named right.
RIGHTS: dict[str, NamedRight] = {}


ENGINE_EXEC = '(allow process-exec (literal (param "ENGINE_COPY")))'
# These are source-profile contracts, separate from accepted provider probes.
# The owner moved engine authority on 9 Dec; observed is unused by require_profile.
ENGINE_RIGHTS = {
    fid: NamedRight(
        finding=fid, name=name, forms=forms, family=re.compile(family),
        observed=re.compile(r"(?!)"), decision="owner-approved 9 Dec engine authority",
        measurement="Runtime engine_plan::render_macos and rights_table")
    for fid, name, forms, family in (
        ("CRITICAL-cc-model-confine-064", "model-gpu", (ENGINE_GPU_CLIENTS,),
         r"^\(allow\b.*\biokit-open"),
        ("CRITICAL-cc-model-confine-059", "model-device-reads",
         (URANDOM_READ, NULL_READ_WRITE_DATA),
         r"^\(allow\b(?=.*\bfile-read)(?:.*/dev\b|[^()]*\)$)"),
        ("CRITICAL-cc-model-confine-069", "model-null-write", (NULL_READ_WRITE_DATA,),
         r"^\(allow\b(?=.*\bfile-write)(?:.*/dev\b|[^()]*\)$)"),
        ("engine-exec", "engine-exec", (ENGINE_EXEC,),
         r"^\(allow\b.*\bprocess(?:-exec\b|\*)"),
    )
}


def _rust_tokens(source):
    """Read Rust strings and punctuation, discarding comments before extraction.

    Strings are tokens so comment marks and braces inside profiles stay data.
    This source gate intentionally launches no compiler or other process.
    """
    token = re.compile(
        r'''//[^\n]*|/\*.*?\*/|'(?:\\.|[^'\\])'|r(?P<hashes>\#*)"(?P<raw>.*?)"(?P=hashes)'''
        r'|"(?:\\.|[^"\\])*"|[A-Za-z_][A-Za-z_0-9]*|[^\s]', re.S)
    for match in token.finditer(source):
        value = match.group()
        if value.startswith(("//", "/*", "'")):
            continue
        if value.startswith('r') and '"' in value:
            yield ("string", match.group("raw"))
        elif value.startswith('"'):
            yield ("string", json.loads(value))
        else:
            yield ("code", value)


def _rust_block(tokens, start):
    """Return a balanced live Rust block after a declaration."""
    opening = tokens.index(("code", "{"), start)
    depth = 1
    for end in range(opening + 1, len(tokens)):
        depth += tokens[end] == ("code", "{")
        depth -= tokens[end] == ("code", "}")
        if depth == 0:
            return tokens[opening + 1:end]
    raise AssertionError("unterminated Rust source block")


def engine_profile_text():
    """Live engine policy templates, before Runtime binds admitted path parameters.

    Read only render_macos and the dictionary rows it consumes, never comments,
    Rust tests, or a stored copy of the resulting sandbox. Dynamic path formats
    stay templates; the named device, GPU and exec rules are exact strings.
    """
    provider = LIVE_MODEL_SB.parents[1].parent / "elastos/crates/elastos-runtime/src/provider"
    plan = list(_rust_tokens((provider / "engine_plan.rs").read_text(encoding="utf-8")))
    start = plan.index(("code", "render_macos"))
    render = _rust_block(plan, start)
    lines = [value for kind, value in render
             if kind == "string" and value.startswith(("(allow ", "(deny ", "(version "))]
    table = list(_rust_tokens((provider / "rights_table.rs").read_text(encoding="utf-8")))
    # Only table declarations before the test module can supply live rows.
    table = table[:table.index(("code", "tests"))]
    rows = {}
    for index, token in enumerate(table):
        if token == ("code", "RightRow") and table[index + 1] == ("code", "{"):
            row = _rust_block(table, index)
            identity = row[row.index(("code", "id")) + 2]
            if identity[0] != "string":  # The RightRow type is not a row value.
                continue
            rules = [value for kind, value in row
                     if kind == "string" and value.startswith("(allow ")]
            rows[identity[1]] = rules
    code = " ".join(value for _, value in render)
    if "engine_row ( & admitted ) . rules" in code:
        lines.extend(rows["engine"])
    if ("provider_rights . rows ( ) . iter ( ) . filter ( | row | row . id = = model-gpu )" in code
            and "lines . extend ( row . rules" in code):
        lines.extend(rows["model-gpu"])
    return "\n".join(lines) + "\n"


def allow_lines(text):
    """Each non-comment line of a profile, stripped."""
    lines = []
    for raw in text.splitlines():
        line = raw.strip()
        if line and not line.startswith(";"):
            lines.append(line)
    return lines


def require_profile(right, text):
    """Raise ``NamedRightExceeded`` unless forms and family stay inside ``right``."""
    lines = allow_lines(text)
    for form in right.forms:
        count = lines.count(form)
        if count != 1:
            raise NamedRightExceeded(
                f"{right.name}: the named form occurs {count} times, not once: {form}"
            )
    wider = [
        line for line in lines if line not in right.forms and right.family.search(line)
    ]
    if wider:
        raise NamedRightExceeded(
            f"{right.name}: allow beyond the named right: " + "; ".join(wider)
        )
    return right


def require(right, text, stdout):
    """Raise ``NamedRightExceeded`` unless ``text`` and ``stdout`` stay inside ``right``.

    Each named line occurs exactly once as a whole line, no other line allows
    the same operation, and the probe printed exactly the measured line.
    """
    require_profile(right, text)
    if right.observed.fullmatch(stdout or "") is None:
        raise NamedRightExceeded(
            f"{right.name}: probe line {stdout!r} is not the measured line"
        )
    return right


def accepted(finding, profile_path, result):
    """The named right for this allow on the live model profile, else None.

    ``result`` must be a launch of that live file: its argv names the
    resolved ``capsules/model-provider/confine.sb``.
    """
    right = RIGHTS.get(finding)
    if right is None:
        return None
    path = Path(profile_path)
    if not path.is_file() or path.resolve() != LIVE_MODEL_SB:
        return None
    argv = [str(arg) for arg in (result.argv or [])]
    if not any(Path(arg).is_absolute() and Path(arg).resolve() == LIVE_MODEL_SB for arg in argv):
        return None
    try:
        return require(right, path.read_text(encoding="utf-8"), result.stdout)
    except NamedRightExceeded:
        return None


def mark_named(case_cls, method_name, right, profile_path, probe, classify, allow="allow"):
    """Replace one model deny test with the named-right check for this run.

    The replacement launches the probe again through ``sandbox-exec`` on the
    live profile, requires an allow, and requires that allow to stay inside
    ``right``. Its docstring names the finding id, the decision line and the
    measurement. A class cleanup restores the deny test, the same way
    ``mark_expected`` restores a recorded escape. ``allow`` is the outcome the
    probe's classifier gives the measured line.
    """
    original = getattr(case_cls, method_name)

    def named(self):
        result = probe(profile_path)
        self.assertEqual(result.argv[0], sbx.SANDBOX_EXEC)
        self.assertIn(os.fspath(profile_path), result.argv)
        self.assertEqual(classify(result), allow)
        require(right, Path(profile_path).read_text(encoding="utf-8"), result.stdout)

    named.__name__ = method_name
    named.__qualname__ = f"{case_cls.__name__}.{method_name}"
    named.__doc__ = f"The live model profile allows this as an {right.label()}."
    setattr(case_cls, method_name, named)
    case_cls.addClassCleanup(setattr, case_cls, method_name, original)


def strip_named_forms(right, text):
    """``text`` with each named line removed once, for a temp plant baseline."""
    lines = text.splitlines(keepends=True)
    kept = [line for line in lines if line.strip() not in right.forms]
    if len(lines) - len(kept) != len(right.forms):
        raise NamedRightExceeded(f"{right.name}: the named forms are not one line each")
    return "".join(kept)
