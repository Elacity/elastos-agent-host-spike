#!/usr/bin/env python3
"""Community link across Runtime versions: a node and Homes installed from different trees.

Homes and the Community node update at different times, so a release must
hold for every pairing. Each arrangement runs the installed two-Home journey
with one build as the Community node and one build as the Homes. That journey
owns the transitions, their evidence and the clean-up; this driver chooses the
builds and keeps one receipt for the four arrangements.

The all-released arrangement is the control. If it fails and every arrangement
with the candidate passed, the control runs once more with fresh Homes. A
candidate arrangement is never repeated.
"""
import argparse
import json
from pathlib import Path
import runpy

JOURNEY = runpy.run_path(str(Path(__file__).with_name("ci-installed-journeys.py")))
BUILDS = ("released", "candidate")
ARRANGEMENTS = [(node, homes) for node in BUILDS for homes in BUILDS]
CONTROL = "node-released-homes-released"
CONTROL_SECOND = CONTROL + "-second"


def arrangement_name(node, homes):
    return f"node-{node}-homes-{homes}"


def mixed_version_decision(control_status, candidate_statuses, retry_status=None):
    """Gate result for the control and the three candidate arrangements.

    Returns (status, retry, note). retry is True only when the control failed
    and every candidate arrangement passed. note is set after the second
    control run.
    """
    candidate_statuses = tuple(candidate_statuses)
    if len(candidate_statuses) != 3 or any(status != "passed" for status in candidate_statuses):
        return "failed", False, None
    if control_status == "passed":
        return "passed", False, None
    if retry_status is None:
        return "failed", True, None
    if retry_status == "passed":
        return "passed", True, "the control needed a second run"
    return "failed", True, "the released version alone fails here"


def missing_side_lines(journey):
    """Which Home did not get which Community post or direct message."""
    lines = []
    observed = journey.get("transitions") or {}
    for transition in JOURNEY["MESSAGE_TRANSITIONS"]:
        name, homes = transition.name, transition.homes
        row = observed.get(name)
        if not row:
            lines.append(f"{name}: no observation")
            continue
        states = row.get("homes") or {}
        for home in homes:
            state = states.get(home) or {}
            if state.get("alive") is False:
                lines.append(f"{name}: Home {home} was not running")
            elif not state.get("carrier_ticket_length"):
                lines.append(f"{name}: Home {home} answered no Carrier ticket")
        members = [home for home in homes if home != "community"]
        received = {(post.get("from"), post.get("to")) for post in (row.get("community") or [])
                    if post.get("received") and post.get("received") == post.get("sent")}
        for sender in members:
            for receiver in members:
                if sender != receiver and (sender, receiver) not in received:
                    lines.append(
                        f"{name}: Home {receiver} did not read the Community post from Home {sender}")
        direct = row.get("direct") or {}
        if not direct.get("sent") or direct.get("received") != direct.get("sent"):
            lines.append(f"{name}: Home b did not receive the direct message from Home a")
        reverse = row.get("reverse") or {}
        if not reverse.get("sent") or reverse.get("received") != reverse.get("sent"):
            lines.append(f"{name}: Home a did not receive the direct answer from Home b")
    return lines


def public_reason_lines(row):
    """Journey reason for a failed arrangement, redacted for the CI log."""
    journey = row.get("journey") or {}
    failure = row.get("failure") or journey.get("failure") or {}
    lines = []
    if failure.get("message"):
        lines.append(str(failure["message"]))
    if journey.get("stage"):
        lines.append("stage: " + str(journey["stage"]))
    if journey.get("browser_failure"):
        lines.extend(str(journey["browser_failure"]).splitlines()[-JOURNEY["BROWSER_LOG_TAIL_LINES"]:])
    lines.extend(journey.get("browser_log_tail") or [])
    lines.extend(missing_side_lines(journey))
    return [JOURNEY["redact"](line)[:JOURNEY["BROWSER_LOG_TAIL_LINE_CHARS"]] for line in lines if line]


def print_arrangement(row, label=None):
    failure = row.get("failure") or row["journey"].get("failure") or {}
    title = label or row["arrangement"]
    print(f"{title}: {row['status']}" + (f"  {failure['message']}" if failure else ""))
    for name, transition in row["journey"].get("transitions", {}).items():
        homes = ", ".join(f"{home}={'carrier' if state['carrier_ticket_length'] else 'silent'}"
                          for home, state in transition.get("homes", {}).items())
        print(f"  {name}: {homes}; Community posts read {len(transition.get('community', []))}; "
              f"direct {'read' if 'direct' in transition else 'missing'}")
    if row["status"] != "passed":
        for line in public_reason_lines(row):
            print("  " + line)


def run_arrangement(node, homes, evidence, fixture_root):
    """One node build against one Home build; the journey's own receipt decides the verdict."""
    row = {"node": {"build": node.name, **node.identity}, "homes": {"build": homes.name, **homes.identity}}
    try:
        JOURNEY["two_home_messages"](homes, evidence, fixture_root=fixture_root, node_build=node)
    # A deadline ends one arrangement; SIGTERM and Ctrl-C end the run.
    except (Exception, JOURNEY["MessageDeadline"]) as error:
        row["failure"] = JOURNEY["observer_failure"](
            "two_home_messages", error, [str(fixture_root), str(node.home), str(homes.home)])
    receipt = evidence / "installed-journeys.json"
    row["journey"] = json.loads(receipt.read_text()) if receipt.exists() else {}
    row["status"] = "passed" if "failure" not in row and JOURNEY["two_home_receipt_valid"](
        row["journey"], homes.identity, node_identity=node.identity) else "failed"
    return row


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    for build in BUILDS:
        parser.add_argument(f"--{build}-home", type=Path, required=True,
                            help=f"isolated HOME of the installed {build} source Home")
        parser.add_argument(f"--{build}-data", type=Path, required=True, help="its elastos data root")
        parser.add_argument(f"--{build}-repo", type=Path, required=True, help="the checkout it was installed from")
    parser.add_argument("--evidence", type=Path, required=True, help="fresh directory for receipts and screenshots")
    parser.add_argument("--fixture-root", type=Path, required=True, help="fresh disposable fixture path")
    arguments = parser.parse_args(argv)
    builds = {build: JOURNEY["installed_build"](build, *(getattr(arguments, f"{build}_{part}")
                                                       for part in ("home", "data", "repo"))) for build in BUILDS}
    evidence, fixture_root = arguments.evidence.resolve(), arguments.fixture_root.resolve()
    evidence.mkdir(parents=True, exist_ok=False)
    fixture_root.mkdir(mode=0o700, parents=True, exist_ok=False)
    receipt = {"arrangements": []}
    try:
        with JOURNEY["message_termination"]():
            for node, homes in ARRANGEMENTS:
                name = arrangement_name(node, homes)
                receipt["arrangements"].append({"arrangement": name, **run_arrangement(
                    builds[node], builds[homes], evidence / name, fixture_root / name)})
            control = receipt["arrangements"][0]
            candidates = [row["status"] for row in receipt["arrangements"][1:]]
            _status, retry, _note = mixed_version_decision(control["status"], candidates)
            if retry:
                receipt["control_second_run"] = {
                    "arrangement": CONTROL,
                    **run_arrangement(builds["released"], builds["released"],
                                      evidence / CONTROL_SECOND, fixture_root / CONTROL_SECOND)}
    finally:
        # rmdir refuses a directory that still holds a fixture, so a leftover fails the run.
        try:
            fixture_root.rmdir()
            receipt["fixture_root_removed"] = True
        except OSError:
            receipt["fixture_root_removed"] = False
        control = receipt["arrangements"][0] if receipt["arrangements"] else {"status": "failed"}
        candidates = [row["status"] for row in receipt["arrangements"][1:]]
        retry_status = (receipt.get("control_second_run") or {}).get("status")
        decided, _retry, note = mixed_version_decision(
            control.get("status"), candidates, retry_status)
        receipt["status"] = "passed" if (
            receipt["fixture_root_removed"] and len(receipt["arrangements"]) == len(ARRANGEMENTS)
            and decided == "passed") else "failed"
        if note:
            receipt["control_note"] = note
        (evidence / "mixed-version-journey.json").write_text(json.dumps(receipt, indent=2) + "\n")
    for row in receipt["arrangements"]:
        print_arrangement(row)
    second = receipt.get("control_second_run")
    if second:
        print_arrangement(second, CONTROL + " second run")
    if receipt.get("control_note"):
        print(receipt["control_note"])
    print("mixed-version status:", receipt["status"])
    raise SystemExit(0 if receipt["status"] == "passed" else 1)


if __name__ == "__main__":
    main()
