"""A person's whole journey, step by step, for paths 10 and 21 to 24.

run.JOURNEYS names the steps of each one. A step that passes, breaks or is not offered yet gets a word of its own in the
result, and the journey goes on after a step that is not offered yet. Steps come from the path file, from the browser script
that does what the person does, or from both: the script asks for what only the computer shows, and `answers` gives it.
"""
import contextlib
import json
import os
import subprocess
import sys
import threading
from pathlib import Path

import run
import v3home
from v3home import ROOT, NoResult, NotConnected, Outside, one_line

v3home.PAGES = tuple(dict.fromkeys((
    *v3home.PAGES, "wallet", "library", "marketplace", "chat-room", "assistant")))


class Journey:
    """`sizes`: a step that the browser does counts only when it was done at each of them, on a desk and on a phone."""

    def __init__(self, case, check, sizes=("",)):
        self.case, self.check, self.sizes, self.told = case, check, sizes, {}
        self.screens = Path(os.environ["V3_WORK"]) / "screens"
        self.screens.mkdir(exist_ok=True)

    def tell(self, step, state, why, size=None):
        """Note how a step ended, and write down what is known now: the worst word that it got, at any size."""
        self.told.setdefault(step, {})[size] = (state, one_line(why))
        with (Path(os.environ["V3_WORK"]) / "steps").open("w") as steps:
            for name, words in self.told.items():
                late = [one for one in self.sizes if None not in words and one not in words]
                words = dict(words, **{one: ("NO RESULT", f"not done on a {one}") for one in late})
                size = min(words, key=lambda one: run.WORST.index(words[one][0]))
                steps.write(f"{self.check}\t{name}\t{words[size][0]}\t{f'on a {size}: ' if size else ''}{words[size][1]}\n")

    @property
    def missing(self):
        return [f"{step}: {why}" for step, words in self.told.items() for state, why in words.values()
                if state == "NOT CONNECTED"]

    @contextlib.contextmanager
    def step(self, name, size=None):
        """One step in the path file itself. As in v3home.Case.check, only a failed assertion is a FAIL."""
        try:
            yield
        except NotConnected as why:
            self.tell(name, "NOT CONNECTED", why, size)
        except AssertionError as wrong:
            self.tell(name, "FAIL", wrong, size)
            raise
        except Exception as error:
            self.tell(name, "NO RESULT", f"{type(error).__name__}: {error}", size)
            raise
        else:
            self.tell(name, "PASS", "as it should", size)

    def browser(self, script, *words, size="", seconds=1500, **answers):
        """Run scripts/<script> in a real browser. Its steps become steps of this journey."""
        real, node = os.environ.get("V3_REAL_HOME", os.path.expanduser("~")), v3home.browser_node()
        if not node:
            raise Outside("tool", "no node or no browser library here, so nobody clicked through the pages")
        errors = Path(os.environ["V3_WORK"]) / "browser.log"
        with errors.open("w") as log:
            run = subprocess.Popen([node, str(ROOT / "scripts" / script), str(self.screens), *map(str, words), *([size] if size else [])],
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True,
                                   env=dict(os.environ, HOME=real))
            late = threading.Timer(seconds, run.kill)
            late.start()
            try:
                for line in run.stdout:
                    said = json.loads(line) if line.startswith("{") else {}
                    if "step" in said:
                        self.tell(said["step"], said["state"], said["why"], size)
                    elif "ask" in said:
                        try:
                            reply = answers[said["ask"].replace(" ", "_")](**said["about"]) or {}
                        except AssertionError as wrong:
                            reply = {"error": str(wrong)}
                        run.stdin.write(json.dumps(reply) + "\n")
                        run.stdin.flush()
                run.wait(60)
            finally:
                late.cancel()
                if run.poll() is None:
                    run.kill()
                    run.wait()
        for one in self.case.homes:
            if one.running and one.process:
                one.record(one.running, "Home's page in a browser")
        words = errors.read_text(errors="replace")
        print(words, file=sys.stderr, flush=True)
        if run.returncode == 3 and "BROWSER DID NOT START" in words:
            raise Outside("tool", f"no browser starts here: {one_line(words)}")
        if run.returncode < 0:
            raise NoResult(f"the browser part did not end within {seconds} seconds")
        assert run.returncode == 0, f"the browser part stopped: {one_line(words)}"

    def in_the_worker(self, step, looks, names):
        """Whether these parts of Home are programs that the worker without keys runs. `looks`: for each size what was
        seen while the person had the app open: (app, a program by its installed manifest, the app of that run on the
        Runtime's list, whether every worker is confined)."""
        with self.step(step):
            for size, seen in looks.items():
                for app, program, running, confined in seen:
                    assert program, f"{size}: {app} is a page of Home again, not a program in the worker"
                    assert running == app, f"{size}: {app} is not running for the screen that she sees"
                    assert confined, f"{size}: cannot confirm the worker of {app}"
                missing = sorted({*names} - {app for app, *_ in seen})
                assert not missing, f"{size}: nobody looked at the worker of {', '.join(missing)}"

    def end(self, proven, what):
        """The whole journey: proven when every step is offered, else what is not offered yet."""
        if self.missing:
            raise NotConnected("; ".join(self.missing))
        proven(what)
