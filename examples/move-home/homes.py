"""Three installed Homes on this computer: Ben's, Maya's new one, and Sam's. People move between them, or you do.

try.sh starts this. The Homes are real: the installed program, a folder of its own for each, a real connection between
them. They know each other because they are in one community of their own; nothing here asks anybody outside.
"""
import json
import os
import shutil
import signal
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/v3-acceptance"))

WORK_ROOT = Path.home() / ".cache/elastos-move-home"
STEPS = "../examples/move-home/people.mjs"


def surroundings(tree):
    """What the Homes of scripts/v3-acceptance need to know."""
    import run
    WORK_ROOT.mkdir(mode=0o700, parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="move-", dir=WORK_ROOT))
    os.environ.update(V3_WORK=str(work), V3_SAFE=str(WORK_ROOT), V3_REAL_HOME=str(Path.home()), V3_START="gateway")
    for name, found in (("V3_NODE", run.node_program()), ("ELASTOS_PLAYWRIGHT_MODULE", run.browser_module(tree))):
        os.environ.pop(name, None)
        if found:
            os.environ[name] = found
    return work


def start(case):
    """Ben's Home, Maya's new Home and Sam's Home, with the switch turned on where somebody moves."""
    import people_app
    from two_homes import fixed_home, join_homes
    ben, maya, sam = (fixed_home(case, name, people_app.lay_out) for name in ("ben", "maya", "sam"))
    for home in (ben, maya, sam):
        people_app.record(home)
    for home in (ben, maya):
        home.run("config", "set", "person_move", "true")
    join_homes(ben, maya, sam)
    return ben, maya, sam


def people_of(home):
    """The folders of the people of this Home."""
    return {folder.name for folder in (home.data / "Users").iterdir() if folder.is_dir()}


def names(home, word):
    """The files of this Home that hold this word, or have it in their name."""
    found = set()
    for path in home.data.rglob("*"):
        if path.is_symlink() or not (word in path.name or path.is_file() and word.encode() in path.read_bytes()):
            continue
        found.add(str(path.relative_to(home.data)))
    return sorted(found)


class Computer:
    """What the page cannot see or do: Ben's computer goes to sleep, and what lies on its disk."""

    def __init__(self, ben):
        self.ben, self.before = ben, set()

    def ben_sleeps(self):
        self.before = people_of(self.ben)
        assert len(self.before) == 2, f"Ben and Maya have a folder each: {self.before}"
        os.kill(self.ben.process.pid, signal.SIGSTOP)

    def ben_is_awake(self):
        os.kill(self.ben.process.pid, signal.SIGCONT)

    def what_is_left_of_her(self, said):
        """Home said where it still names her. Here somebody else looks, and finds nothing that it did not say."""
        gone = self.before - people_of(self.ben)
        assert len(gone) == 1, f"one folder went, and Ben's stayed: {self.before} {gone}"
        found = names(self.ben, gone.pop())
        silent = [path for path in found if not any(path.startswith(place) for place in said)]
        assert not silent, f"she is still named in {silent}, and Home said only {said}"
        return {}


def walk(case):
    """People do it, in real browsers."""
    import journey
    with case.check("MOVE") as proven:
        homes = start(case)
        told = journey.Journey(case, "MOVE")
        computer = Computer(homes[0])
        told.browser(STEPS, *(home.origin for home in homes),
                     ben_sleeps=computer.ben_sleeps, ben_is_awake=computer.ben_is_awake,
                     what_is_left_of_her=computer.what_is_left_of_her)
        told.end(proven, "Maya took her things from Ben's Home to her own, and Sam still reaches her")


def by_hand(case):
    """The Homes run until you stop them, and you are everybody."""
    with case.check("MOVE") as proven:
        ben, maya, sam = start(case)
        print(f"""
  Ben's Home:       {ben.origin}/home/
  Maya's new Home:  {maya.origin}/home/
  Sam's Home:       {sam.origin}/home/

Open each one in a browser of its own, or in a private window: they share the name of this computer, and one browser
keeps one sign-in for it. README.md in this folder says what to click. Press Enter here to stop the Homes.""", flush=True)
        sys.stdin.readline()
        proven("the Homes ran until you stopped them")


def main():
    hand = "--by-hand" in sys.argv[1:]
    work = surroundings(ROOT)
    import v3home
    if not hand and not v3home.browser_node():
        raise SystemExit("There is no node or no browser library here (ELASTOS_PLAYWRIGHT_MODULE). Try --by-hand.")
    with v3home.Case("MOVE") as case:
        (by_hand if hand else walk)(case)
    good = case.rows["MOVE"][0] == "PASS"
    steps, pictures = work / "steps", work / "screens"
    if steps.is_file():
        print()
        for line in steps.read_text().splitlines():
            _, step, state, why = line.split("\t", 3)
            print(f"  {state:<14} {step}{'' if state == 'PASS' else f': {why}'}")
    if pictures.is_dir() and any(pictures.iterdir()):
        kept = Path(os.environ.get("MOVE_HOME_PICTURES") or ROOT / "target/move-home")
        kept.mkdir(parents=True, exist_ok=True)
        for picture in pictures.iterdir():
            shutil.copy2(picture, kept / picture.name)
        print(f"\nPictures: {kept}")
    if good:
        shutil.rmtree(work)
    else:
        print(f"\nThe Homes of this try are still in {work}")
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
