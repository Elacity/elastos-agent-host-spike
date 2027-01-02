#!/usr/bin/env python3
"""Whether the journeys that guard every change went well: a person's first day (E2E-1), a paid app of somebody else
(E2E-2), writing to a friend (E2E-3) and an agent that works for its owner (E2E-4).

  journey_gate.py COMMIT RESULT.json    green (exit 0) or red, with the reason for each thing that is not as it should be
  journey_gate.py --paths               the paths of these journeys, for scripts/ci-journeys.sh
  journey_gate.py --offered             {journey: [each step that people have today]} of all journeys, for the last step of
                                        v3-installed-paths.yml: "not connected" is no answer for one of these

RESULT.json is what run.py wrote on one system. It counts only when it is for this very commit, with the programs that a
release ships and with Home started as a person starts it. combine.inspect refuses a table that contradicts itself.

Every step has to pass. The one exception is a step that run.JOURNEYS lists with a reason why Home does not offer it yet, or
that NOT_HERE lists below, while it says exactly that. So a step that people have today and that is "not connected" tomorrow is red. And a step
that works although it still has such a reason is red too: whoever connects it takes the reason away in the same change, and
from then on it is guarded like the others.

The words are neutral, as in the table: a run in public prints them.
"""
import json
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import combine  # noqa: E402 - beside this file
import run  # noqa: E402

GUARDED = ("E2E-1", "E2E-2", "E2E-3", "E2E-4")
# What the run of every change cannot show yet, and why. The table says NOT CONNECTED for it, so the check stays open there
# and in combine.py. Without this list no change could be green, and a gate that is always red guards nothing.
APART = "each person starts Home on a separate computer"
NOT_HERE = {
    "E2E-1": {
        run.DOWNLOAD: "the run of every change prepares no release; downloaded_home.py says how path 21 gets one",
    },
    "E2E-3": dict.fromkeys((
        APART,
        "the two Homes use a relay between separate sites for the Chat exchange",
        "mDNS supplies the direct LAN route for the Chat exchange",
        "only Runtime handles raw sockets and IP addresses during the relay Chat exchange",
        "only Runtime handles raw sockets and IP addresses during the direct Chat exchange",
    ), "the run of every change has one computer; two_computers.py says how path 23 gets a second one"),
}


def excuses(check):
    """{step: why it may say "not connected", or nothing}"""
    return {step: why or NOT_HERE.get(check, {}).get(step, "") for step, why in run.JOURNEYS[check].items()}


def faults_of(row):
    """What is wrong with this journey. Its steps come first; the journey itself is named when they do not explain it."""
    check, state = row["check"], row["state"]
    if not row["ran"]:
        return [f"{check}: it was not walked"]
    found = []
    # The per-change run installs directly. Only the release run has a first-day publisher.
    # Two people on one computer are known to be open, and once two computers try it nothing here excuses that start.
    second = (check in run.TWO_HOMES and check not in ("E2E-1", "E2E-3")) or bool(excuses(check).get(APART))
    if row["start"] != "home" and not (row["start"] == "home+second" and second):
        found.append(f"{check}: its Home was not started as a person does")
    for step, why in excuses(check).items():
        word = row["steps"][step]
        if why and word == "PASS":
            found.append(f"{check}, {step}: it works now, and this gate still says \"{why}\". Take these words away in the "
                         "same change, so that nobody can break it unseen")
        elif word != ("NOT CONNECTED" if why else "PASS"):
            found.append(f"{check}, {step}: {word}")
    if state != "PASS" and state not in row["steps"].values():
        found.append(f"{check}: {state}: {row['reason']}")
    return found


def judge(result, commit):
    """What stands between this result and green; nothing when it is green."""
    found = []
    if result["commit"] != commit:
        found.append(f"the result is for another commit, {result['commit']}")
    if result["build"] != "shipped":
        found.append(f"the programs are {run.BUILDS[result['build']]}: not what a release ships")
    if result["start"] != "home":
        found.append(f"Home was started with {run.STARTS[result['start']]}")
    rows = {row["check"]: row for row in result["rows"]}
    return found + [fault for check in GUARDED for fault in faults_of(rows[check])]


def main(words):
    if words == ["--paths"]:
        print(*(number for number, (_, checks) in run.PATHS.items() if set(checks) & set(GUARDED)))
        return 0
    if words == ["--offered"]:
        print(json.dumps({check: [step for step, why in steps.items() if not why] for check, steps in run.JOURNEYS.items()}))
        return 0
    if len(words) != 2:
        raise SystemExit(__doc__)
    commit, file = words[0], Path(words[1])
    if not file.is_file():
        raise SystemExit(f"red: there is no result, {file} was not written")
    try:
        result = json.loads(file.read_text())
        combine.inspect(file, result)
        found = judge(result, commit)
    except (ValueError, KeyError, TypeError, AttributeError) as wrong:
        raise SystemExit(f"red: {file} cannot be read: {type(wrong).__name__} {wrong}") from None
    if found:
        print("\n".join(f"red: {fault}" for fault in found))
        return 1
    print(f"green on {combine.SYSTEMS[result['platform']]}: {', '.join(GUARDED)}")
    for check in GUARDED:
        for step, why in excuses(check).items():
            if why:
                print(f"  not connected yet, {check}, {step}: {why}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
