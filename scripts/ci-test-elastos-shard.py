#!/usr/bin/env python3
"""Split the elastos workspace test list across two CI shards.

Harness tests (the `: test` lines `cargo test --workspace -- --list` prints
outside `Doc-tests`) are assigned by the low bit of SHA-256 over the test
name. A few names are pinned so the step that already runs them stays on
that shard. The browser-vz-engine-supervisor binary stays whole on shard 0:
its lifetime-lock tests share process-wide flock state with sibling tests,
and `cargo test -- --exact` argv batches would otherwise run a subset.
`cargo test -- --exact` does not run doctests: rustdoc filters them out.
Shard 0 runs `cargo test --workspace --doc` once. Shard 0's
`cargo test --doc -- --list` must match the `Doc-tests` section of the full
list. The two harness lists must be disjoint and their multiset union must
equal the full harness list.

The commands stay `cargo test --workspace` with the workspace package
selection, so both shards build the same feature graph as the single job did.
"""
from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

FULL_NAME = "full-list.txt"
SHARD_NAME = "shard-list.txt"
DOC_NAME = "doc-list.txt"
ARTIFACT = "test-elastos-list"
ARGV_BUDGET = 100_000

# The hosted proof runs the AppArmor test before it turns the sysctl off.
# The B4-R step runs those three names again, on shard 1, as it does today
# after the workspace run.
PINS = {
    "provider::engine_owner::tests::stock_ubuntu_apparmor_refuses_engine_start": 0,
    "resource_bridge::tests::b4r_read_grant_on_localhost_write_is_refused_before_effect": 1,
    "resource_bridge::tests::b4r_write_grant_on_localhost_read_is_refused": 1,
    "resource_bridge::tests::b4r_webspace_write_required_right_is_unchanged_from_base": 1,
}
# Keep this binary whole. Hash-splitting it, or splitting its names across
# argv batches, ran shard 0's lock tests beside ungated sibling spawns and
# without the rest of the binary (merge-queue mq2314).
UNSPLIT_UNIT = "src/bin/browser-vz-engine-supervisor.rs"
UNSPLIT_SHARD = 0
_ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")


class ShardSplitError(Exception):
    """The shard lists do not partition the workspace list."""


def assign(
    name: str,
    pins: dict[str, int] | None = None,
    unsplit: set[str] | None = None,
) -> int:
    if unsplit and name in unsplit:
        return UNSPLIT_SHARD
    chosen = PINS if pins is None else pins
    pinned = chosen.get(name)
    if pinned is not None:
        if pinned not in (0, 1):
            raise ShardSplitError(f"pin for {name} is {pinned}")
        return pinned
    return hashlib.sha256(name.encode("utf-8")).digest()[0] & 1


def partition(
    names: list[str],
    pins: dict[str, int] | None = None,
    unsplit: set[str] | None = None,
) -> tuple[list[str], list[str]]:
    shards: tuple[list[str], list[str]] = ([], [])
    for name in names:
        shards[assign(name, pins, unsplit)].append(name)
    return shards


def _strip_ansi(text: str) -> str:
    return _ANSI.sub("", text)


def is_unsplit_unit(unit: str) -> bool:
    return UNSPLIT_UNIT in unit


def is_list_header(line: str) -> str | None:
    stripped = line.strip()
    if stripped.startswith("Running "):
        return "harness"
    if stripped.startswith("Doc-tests ") and stripped.split(None, 1)[0] == "Doc-tests":
        return "doc"
    return None


def is_list_summary(line: str) -> bool:
    stripped = line.strip()
    return stripped.endswith(", 0 benchmarks") and (
        stripped.endswith(" tests, 0 benchmarks")
        or stripped.endswith(" test, 0 benchmarks")
    )


def unsplit_names_from_list(text: str) -> set[str]:
    names: set[str] = set()
    unit = ""
    in_unit = False
    pending: list[str] = []
    for raw in _strip_ansi(text).splitlines():
        line = raw.strip()
        header = is_list_header(line)
        if header == "doc":
            unit = ""
            in_unit = False
            pending = []
            continue
        if header == "harness":
            # Cargo can flush this binary's stdout `: test` rows before its
            # stderr `Running` header. Those names wait here for the header.
            if is_unsplit_unit(line):
                names.update(pending)
            unit = line
            in_unit = True
            pending = []
            continue
        # The summary line ends this unit. A later stdout row belongs to the
        # next header, not to the binary that just finished.
        if is_list_summary(line):
            unit = ""
            in_unit = False
            continue
        name = test_name(line)
        if name is None:
            continue
        if in_unit and is_unsplit_unit(unit):
            names.add(name)
        elif not in_unit:
            pending.append(name)
    return names


def test_name(line: str) -> str | None:
    """A libtest `--list` row, or None for cargo's other lines."""
    marker = ": test"
    found = line.rfind(marker)
    if found <= 0:
        return None
    suffix = line[found + len(marker):]
    if suffix and not suffix.startswith(" #"):
        return None
    name = line[:found].strip()
    if not name:
        return None
    return name


def parse_cargo_list(text: str) -> tuple[list[str], list[str]]:
    """Harness names, then doctest names, in list order."""
    harness: list[str] = []
    docs: list[str] = []
    mode = "harness"
    section_closed = False
    seen_header = False
    pending: list[str] = []
    for raw in _strip_ansi(text).splitlines():
        line = raw.strip()
        header = is_list_header(line)
        if header:
            if pending:
                if header == "doc":
                    docs.extend(pending)
                else:
                    harness.extend(pending)
                pending = []
            mode = header
            section_closed = False
            seen_header = True
            continue
        if is_list_summary(line):
            section_closed = True
            continue
        name = test_name(line)
        if name is None:
            continue
        # Rows can flush before the first header, and again after a summary
        # until the next header arrives. Hold them for that header.
        if not seen_header or section_closed:
            pending.append(name)
        elif mode == "doc":
            docs.append(name)
        else:
            harness.append(name)
    if pending:
        if not seen_header:
            harness.extend(pending)
        else:
            raise ShardSplitError(
                "cargo list has test rows after the last section header: "
                + sample(pending)
            )
    return harness, docs


def merge_list_streams(stderr_text: str, stdout_text: str) -> str:
    """Rebuild a list file with each stderr header before its stdout rows.

    Cargo writes `Running` and `Doc-tests` on stderr and `: test` rows on
    stdout. A merged capture can flush those streams in either order. Each
    stream keeps its own order, so pairing headers with stdout summaries
    restores a list the parsers can read.
    """
    err_raw = stderr_text.splitlines()
    out_raw = stdout_text.splitlines()
    headers = [
        index
        for index, line in enumerate(err_raw)
        if is_list_header(_strip_ansi(line))
    ]
    sections: list[list[str]] = []
    current: list[str] = []
    for line in out_raw:
        current.append(line)
        if is_list_summary(_strip_ansi(line)):
            sections.append(current)
            current = []
    if not headers:
        if sections or current:
            raise ShardSplitError(
                "cargo list stdout has test rows but stderr has no "
                "Running or Doc-tests headers"
            )
        parts = [text for text in (stderr_text, stdout_text) if text]
        return "".join(parts)
    if current:
        raise ShardSplitError("cargo list stdout has lines after the last summary")
    if len(sections) != len(headers):
        raise ShardSplitError(
            "cargo list headers "
            f"({len(headers)}) do not match stdout sections ({len(sections)})"
        )
    merged: list[str] = []
    section_i = 0
    header_at = set(headers)
    for index, line in enumerate(err_raw):
        merged.append(line)
        if index in header_at:
            merged.extend(sections[section_i])
            section_i += 1
    if not merged:
        return ""
    return "\n".join(merged) + "\n"


def sample(names: list[str]) -> str:
    shown = ", ".join(names[:5])
    if len(names) > 5:
        return f"{shown} (+{len(names) - 5} more)"
    return shown or "(none)"


def multiset_diff(expected: list[str], actual: list[str]) -> tuple[list[str], list[str]]:
    want, got = Counter(expected), Counter(actual)
    missing: list[str] = []
    extra: list[str] = []
    for name in sorted(set(want) | set(got)):
        delta = want[name] - got[name]
        if delta > 0:
            missing.extend([name] * delta)
        elif delta < 0:
            extra.extend([name] * (-delta))
    return missing, extra


def assert_harness_union(full: list[str], left: list[str], right: list[str]) -> None:
    if not full:
        raise ShardSplitError("workspace list has no harness tests")
    overlap = Counter(left) & Counter(right)
    if overlap:
        raise ShardSplitError("a harness test is in both shards: " + sample(list(overlap)))
    missing, extra = multiset_diff(full, left + right)
    if missing or extra:
        raise ShardSplitError(
            "harness union differs from the full list: "
            f"missing {sample(missing)}; extra {sample(extra)}"
        )
    if len(full) >= 2 and (not left or not right):
        raise ShardSplitError("one shard would run every harness test")


def assert_docs(full_docs: list[str], shard: int, docs: list[str]) -> None:
    if shard == 0:
        missing, extra = multiset_diff(full_docs, docs)
        if missing or extra:
            raise ShardSplitError(
                "shard 0 doctest list differs from the full list: "
                f"missing {sample(missing)}; extra {sample(extra)}"
            )
        return
    if docs:
        raise ShardSplitError("shard 1 listed a doctest: " + sample(docs))


def verify_shard_lists(shard: int, full_text: str, shard_text: str, doc_text: str) -> None:
    full_h, full_d = parse_cargo_list(full_text)
    shard_h, shard_d = parse_cargo_list(shard_text)
    doc_h, doc_d = parse_cargo_list(doc_text)
    if shard_d:
        raise ShardSplitError("exact list selected a doctest: " + sample(shard_d))
    if doc_h:
        raise ShardSplitError("doctest list selected a harness test: " + sample(doc_h))
    unsplit = unsplit_names_from_list(full_text)
    if UNSPLIT_UNIT in _strip_ansi(full_text) and not unsplit:
        raise ShardSplitError("browser-vz-engine-supervisor tests were not listed")
    left, right = partition(full_h, unsplit=unsplit)
    if shard == UNSPLIT_SHARD:
        missing_unsplit = sorted(unsplit - set(shard_h))
        if missing_unsplit:
            raise ShardSplitError(
                "browser-vz-engine-supervisor tests must stay on shard 0: "
                + sample(missing_unsplit)
            )
    else:
        listed_unsplit = sorted(unsplit & set(shard_h))
        if listed_unsplit:
            raise ShardSplitError(
                "shard 1 listed a browser-vz-engine-supervisor test: "
                + sample(listed_unsplit)
            )
    assert_harness_union(full_h, left, right)
    expected = left if shard == 0 else right
    missing, extra = multiset_diff(expected, shard_h)
    if missing or extra:
        raise ShardSplitError(
            f"shard {shard} cargo list differs from its half: "
            f"missing {sample(missing)}; extra {sample(extra)}"
        )
    assert_docs(full_d, shard, doc_d)


def _reject(name: str) -> None:
    if not name or name.startswith("-") or "\n" in name or "\x00" in name or name.strip() != name:
        raise ShardSplitError(f"refusing test name {name!r}")


def _batch_sorted(names: list[str]) -> list[list[str]]:
    batches: list[list[str]] = []
    current: list[str] = []
    size = 0
    for name in names:
        extra = len(name.encode("utf-8")) + 1
        if current and size + extra > ARGV_BUDGET:
            batches.append(current)
            current = []
            size = 0
        current.append(name)
        size += extra
    if current:
        batches.append(current)
    return batches


def harness_batches(
    names: list[str],
    keep_together: set[str] | None = None,
) -> list[list[str]]:
    unique: list[str] = []
    seen: set[str] = set()
    for name in names:
        if name in seen:
            continue
        seen.add(name)
        _reject(name)
        unique.append(name)
    unique.sort()
    grouped = set(keep_together or ())
    held = [name for name in unique if name in grouped]
    rest = [name for name in unique if name not in grouped]
    batches: list[list[str]] = []
    if held:
        size = sum(len(name.encode("utf-8")) + 1 for name in held)
        if size > ARGV_BUDGET:
            raise ShardSplitError(
                "browser-vz-engine-supervisor tests exceed the argument budget"
            )
        batches.append(held)
    batches.extend(_batch_sorted(rest))
    return batches


def full_list_command() -> list[str]:
    return ["cargo", "test", "--workspace", "--color", "never", "--", "--list"]


def harness_list_command(names: list[str]) -> list[str]:
    return ["cargo", "test", "--workspace", "--color", "never", "--", "--list", "--exact", *names]


def harness_run_command(names: list[str]) -> list[str]:
    return ["cargo", "test", "--workspace", "--no-fail-fast", "--", "--exact", *names]


def doc_list_command() -> list[str]:
    return ["cargo", "test", "--workspace", "--doc", "--color", "never", "--", "--list"]


def doc_run_command() -> list[str]:
    return ["cargo", "test", "--workspace", "--doc", "--no-fail-fast"]


def planned_runs(
    shard: int,
    harness: list[str],
    keep_together: set[str] | None = None,
) -> list[list[str]]:
    if shard not in (0, 1):
        raise ShardSplitError(f"shard must be 0 or 1, got {shard}")
    held = keep_together if shard == UNSPLIT_SHARD else None
    commands = [
        harness_run_command(batch) for batch in harness_batches(harness, held)
    ]
    if not commands:
        raise ShardSplitError(f"shard {shard} has no harness tests to run")
    if shard == 0:
        commands.append(doc_run_command())
    return commands


def _capture(command: list[str], destination: Path, append: bool) -> None:
    # Cargo writes "Running" and "Doc-tests" on stderr and the `: test` rows
    # on stdout. Capture the streams apart, then write each header before its
    # rows. A merged capture can flush stdout first, and then shard 0 treats
    # doctests as harness tests and drops the supervisor unsplit set.
    mode = "a" if append else "w"
    before = destination.stat().st_size if append and destination.exists() else 0
    with tempfile.TemporaryDirectory() as tmp:
        out_path = Path(tmp) / "stdout.txt"
        err_path = Path(tmp) / "stderr.txt"
        with out_path.open("w", encoding="utf-8") as out_handle, err_path.open(
            "w", encoding="utf-8"
        ) as err_handle:
            result = subprocess.run(command, stdout=out_handle, stderr=err_handle)
        stdout_text = out_path.read_text(encoding="utf-8")
        stderr_text = err_path.read_text(encoding="utf-8")
    if result.returncode != 0:
        text = stderr_text + stdout_text
        with destination.open(mode, encoding="utf-8") as handle:
            handle.write(text)
        # Repeat the new bytes on stderr so the step log still names the failure.
        added = destination.read_bytes()[before:]
        shown = added.decode("utf-8", errors="replace")
        if shown:
            sys.stderr.write(shown if shown.endswith("\n") else shown + "\n")
        raise ShardSplitError(f"{command[0]} {command[1]} exited {result.returncode}")
    stderr_has_header = any(
        is_list_header(_strip_ansi(line)) for line in stderr_text.splitlines()
    )
    stdout_has_header = any(
        is_list_header(_strip_ansi(line)) for line in stdout_text.splitlines()
    )
    if stderr_has_header:
        merged = merge_list_streams(stderr_text, stdout_text)
    elif stdout_has_header:
        # A wrapper or `2>&1` can already merge the streams onto stdout.
        merged = stdout_text if stdout_text.endswith("\n") else stdout_text + "\n"
        if stderr_text:
            merged = stderr_text + merged
    else:
        merged = merge_list_streams(stderr_text, stdout_text)
    with destination.open(mode, encoding="utf-8") as handle:
        handle.write(merged)


def _run_all(commands: list[list[str]]) -> None:
    failed = 0
    for command in commands:
        exact = command.index("--exact") + 1 if "--exact" in command else None
        count = len(command) - exact if exact is not None else 0
        label = "doctests" if "--doc" in command else f"{count} exact harness names"
        print(f"+ cargo test --workspace ({label})", flush=True)
        result = subprocess.run(command)
        if result.returncode != 0:
            failed += 1
    if failed:
        raise ShardSplitError(f"{failed} cargo test command(s) failed")


def write_lists(shard: int, list_dir: Path) -> tuple[list[str], list[str]]:
    if shard not in (0, 1):
        raise ShardSplitError(f"shard must be 0 or 1, got {shard}")
    list_dir.mkdir(parents=True, exist_ok=True)
    full_path = list_dir / FULL_NAME
    shard_path = list_dir / SHARD_NAME
    doc_path = list_dir / DOC_NAME
    _capture(full_list_command(), full_path, append=False)
    full_text = full_path.read_text(encoding="utf-8")
    full_h, _full_d = parse_cargo_list(full_text)
    unsplit = unsplit_names_from_list(full_text)
    left, right = partition(full_h, unsplit=unsplit)
    assert_harness_union(full_h, left, right)
    owned = left if shard == 0 else right
    held = unsplit if shard == UNSPLIT_SHARD else None
    batches = harness_batches(owned, held)
    if not batches:
        raise ShardSplitError(f"shard {shard} has no harness tests")
    # Parse each --exact batch on its own. Cargo still prints Doc-tests
    # headers after a harness batch, and a combined parse would stay in doc
    # mode when the next batch's rows arrive.
    shard_chunks: list[str] = []
    with tempfile.TemporaryDirectory() as batch_dir:
        for index, batch in enumerate(batches):
            batch_path = Path(batch_dir) / f"batch-{index}.txt"
            _capture(harness_list_command(batch), batch_path, append=False)
            batch_text = batch_path.read_text(encoding="utf-8")
            _batch_h, batch_d = parse_cargo_list(batch_text)
            if batch_d:
                raise ShardSplitError(
                    "exact list selected a doctest: " + sample(batch_d)
                )
            shard_chunks.append(
                batch_text if batch_text.endswith("\n") else batch_text + "\n"
            )
    shard_path.write_text("".join(shard_chunks), encoding="utf-8")
    if shard == 0:
        _capture(doc_list_command(), doc_path, append=False)
    else:
        doc_path.write_text("shard 1 runs no doctests\n", encoding="utf-8")
    verify_shard_lists(
        shard,
        full_text,
        shard_path.read_text(encoding="utf-8"),
        doc_path.read_text(encoding="utf-8"),
    )
    return full_h, owned


def execute(shard: int, list_dir: Path) -> None:
    _full_h, owned = write_lists(shard, list_dir)
    full_text = (list_dir / FULL_NAME).read_text(encoding="utf-8")
    full_h, full_d = parse_cargo_list(full_text)
    print(
        f"Workspace listed tests: {len(full_h) + len(full_d)}",
        flush=True,
    )
    print(f"Shard {shard} harness tests: {len(owned)}", flush=True)
    unsplit = unsplit_names_from_list(full_text)
    held = unsplit if shard == UNSPLIT_SHARD else None
    _run_all(planned_runs(shard, owned, held))


def show(shard: int, list_dir: Path) -> None:
    try:
        full_text = (list_dir / FULL_NAME).read_text(encoding="utf-8")
        shard_text = (list_dir / SHARD_NAME).read_text(encoding="utf-8")
        doc_text = (list_dir / DOC_NAME).read_text(encoding="utf-8")
    except FileNotFoundError as error:
        raise ShardSplitError(f"{list_dir.name} is missing {error.filename}") from error
    verify_shard_lists(shard, full_text, shard_text, doc_text)
    full_h, full_d = parse_cargo_list(full_text)
    shard_h, _shard_d = parse_cargo_list(shard_text)
    print(f"Workspace listed tests: {len(full_h) + len(full_d)}")
    print(f"Shard {shard} harness tests: {len(shard_h)}")
    print(f"Shard {shard} doctests: {len(full_d if shard == 0 else [])}")


def check_union(root: Path) -> None:
    sides = []
    for shard in (0, 1):
        directory = root / f"{ARTIFACT}-{shard}"
        if not directory.is_dir():
            raise ShardSplitError(f"missing artifact directory {directory.name}")
        try:
            full_text = (directory / FULL_NAME).read_text(encoding="utf-8")
            shard_text = (directory / SHARD_NAME).read_text(encoding="utf-8")
            doc_text = (directory / DOC_NAME).read_text(encoding="utf-8")
        except FileNotFoundError as error:
            raise ShardSplitError(f"{directory.name} is missing {error.filename}") from error
        verify_shard_lists(shard, full_text, shard_text, doc_text)
        sides.append((full_text, shard_text, doc_text))
    fulls = [parse_cargo_list(side[0]) for side in sides]
    if Counter(fulls[0][0]) != Counter(fulls[1][0]) or Counter(fulls[0][1]) != Counter(fulls[1][1]):
        raise ShardSplitError("the two shards listed different workspace tests")
    left = parse_cargo_list(sides[0][1])[0]
    right = parse_cargo_list(sides[1][1])[0]
    assert_harness_union(fulls[0][0], left, right)
    assert_docs(fulls[0][1], 0, parse_cargo_list(sides[0][2])[1])
    assert_docs(fulls[0][1], 1, parse_cargo_list(sides[1][2])[1])
    print(
        f"Workspace listed tests: {len(fulls[0][0]) + len(fulls[0][1])}; "
        f"shard 0 harness {len(left)}; shard 1 harness {len(right)}"
    )


def _parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Split elastos workspace tests across two shards.")
    sub = parser.add_subparsers(dest="cmd", required=True)
    run = sub.add_parser("run", help="list, check this shard, then run it")
    run.add_argument("--shard", type=int, required=True)
    run.add_argument("--list-dir", type=Path, required=True)
    shown = sub.add_parser("show", help="re-check lists this shard already wrote")
    shown.add_argument("--shard", type=int, required=True)
    shown.add_argument("--list-dir", type=Path, required=True)
    check = sub.add_parser("check-union", help="fail unless the two shards partition the full list")
    check.add_argument("--dir", type=Path, required=True)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(sys.argv[1:] if argv is None else argv)
    try:
        if args.cmd == "run":
            execute(args.shard, args.list_dir)
        elif args.cmd == "show":
            show(args.shard, args.list_dir)
        else:
            check_union(args.dir)
    except ShardSplitError as error:
        print(f"::error::ci-test-elastos-shard: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
