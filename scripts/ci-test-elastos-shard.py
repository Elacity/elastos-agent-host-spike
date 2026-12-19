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


def unsplit_names_from_list(text: str) -> set[str]:
    names: set[str] = set()
    unit = ""
    mode = "harness"
    for raw in _strip_ansi(text).splitlines():
        line = raw.strip()
        if line.startswith("Doc-tests ") and line.split(None, 1)[0] == "Doc-tests":
            mode = "doc"
            continue
        if line.startswith("Running "):
            unit = line
            mode = "harness"
            continue
        # Cargo can flush the next binary's stdout `: test` row before that
        # binary's stderr `Running` header. The summary line ends this unit.
        if line.endswith(", 0 benchmarks") and (
            line.endswith(" tests, 0 benchmarks")
            or line.endswith(" test, 0 benchmarks")
        ):
            unit = ""
            continue
        name = test_name(line)
        if name is None or mode != "harness":
            continue
        if is_unsplit_unit(unit):
            names.add(name)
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
    for raw in _strip_ansi(text).splitlines():
        line = raw.strip()
        if line.startswith("Doc-tests ") and line.split(None, 1)[0] == "Doc-tests":
            mode = "doc"
            continue
        if line.startswith("Running "):
            mode = "harness"
            continue
        name = test_name(line)
        if name is None:
            continue
        if mode == "doc":
            docs.append(name)
        else:
            harness.append(name)
    return harness, docs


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
    left, right = partition(full_h, unsplit=unsplit)
    if unsplit and not unsplit <= set(left):
        raise ShardSplitError(
            "browser-vz-engine-supervisor tests must stay on shard 0: "
            + sample(sorted(unsplit - set(left)))
        )
    if unsplit & set(right):
        raise ShardSplitError(
            "shard 1 listed a browser-vz-engine-supervisor test: "
            + sample(sorted(unsplit & set(right)))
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
    # on stdout. Both streams go into the list file. Without the headers,
    # shard 0 treats doctests as harness tests and stops before it runs any.
    mode = "a" if append else "w"
    before = destination.stat().st_size if append and destination.exists() else 0
    with destination.open(mode, encoding="utf-8") as handle:
        result = subprocess.run(command, stdout=handle, stderr=subprocess.STDOUT)
    if result.returncode != 0:
        # The compiler text is in the list file with the headers. Repeat the
        # new bytes on stderr so the step log still names the failure.
        added = destination.read_bytes()[before:]
        text = added.decode("utf-8", errors="replace")
        if text:
            sys.stderr.write(text if text.endswith("\n") else text + "\n")
        raise ShardSplitError(f"{command[0]} {command[1]} exited {result.returncode}")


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
    for index, batch in enumerate(batches):
        _capture(harness_list_command(batch), shard_path, append=index > 0)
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
