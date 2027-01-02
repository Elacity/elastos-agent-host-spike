#!/usr/bin/env python3
"""The judge of the journeys must be red for everything that is not a walked journey, and the command that every system
runs must walk each journey as often as it was told, with the programs that it built, and must not hide a red one."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
TOOLS = HERE / "v3-acceptance"
sys.dont_write_bytecode = True
sys.path.insert(0, str(TOOLS))


def module(name):
    spec = importlib.util.spec_from_file_location(name, TOOLS / f"{name}.py")
    loaded = importlib.util.module_from_spec(spec)
    sys.modules[name] = loaded
    spec.loader.exec_module(loaded)
    return loaded


run = module("run")
gate = module("journey_gate")
COMMIT = "c" * 40


def table(**changes):
    """What run.py writes when all four journeys went as well as this version can: the steps that it does not offer yet say
    so. `changes`: a journey ("E2E-1") with what is different in its row, or a field of the whole result."""
    rows = [dict(check=name, path=0, title=title, state="NO RESULT", ran=False, test="none", start="none", reason="elsewhere")
            for name, title in run.MEASURED.items()]
    for number, (title, checks) in run.PATHS.items():
        for check in checks:
            row = dict(check=check, path=number, title=title, state="NOT CONNECTED", ran=False, test="none", start="none",
                       reason="not run this time (--path)")
            if check in gate.GUARDED:
                steps = {step: "NOT CONNECTED" if why else "PASS" for step, why in gate.excuses(check).items()}
                row.update(state=min(steps.values(), key=run.WORST.index), ran=True, test="branch", steps=steps,
                           start="home+second" if check in ("E2E-2", "E2E-3") else "home", reason="see its steps",
                           test_file=f"scripts/v3-acceptance/path-{number}-a.py", test_sha256="a" * 64,
                           helpers={"scripts/v3-acceptance/v3home.py": "b" * 64})
            row.update(changes.pop(check.replace("-", "_"), {}))
            rows.append(row)
    result = dict(schema=run.SCHEMA, harness=run.harness(), commit=COMMIT, start="home", build="shipped", program_sha256="d" * 64,
                  programs_sha256="e" * 64, platform="Linux-x86_64", part=None, rows=rows)
    result.update(changes)
    result.setdefault("passed", sorted(row["check"] for row in rows if row["state"] == "PASS"))
    return result


def steps(check, **words):
    """The steps of this journey as in table(), but the one at a position ("at_2") with another word."""
    told = {step: "NOT CONNECTED" if why else "PASS" for step, why in gate.excuses(check).items()}
    for at, word in words.items():
        told[list(told)[int(at.removeprefix("at_"))]] = word
    return dict(steps=told, state=min(told.values(), key=run.WORST.index))


class GateTest(unittest.TestCase):
    def judge(self, result, commit=COMMIT):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "v3-acceptance.json"
            if result is not None:
                file.write_text(result if isinstance(result, str) else json.dumps(result))
            words = io.StringIO()
            with contextlib.redirect_stdout(words):
                try:
                    code = gate.main([commit, str(file)])
                except SystemExit as stop:  # what Python itself does with it: words are an error
                    code = stop.code if isinstance(stop.code, int) else 1
                    print(stop.code)
            return code, words.getvalue()

    def red(self, words, result, commit=COMMIT):
        code, said = self.judge(result, commit)
        self.assertEqual(code, 1, said)
        self.assertIn(words, said)

    def test_four_walked_journeys_are_green_and_what_is_not_offered_yet_is_named(self):
        code, said = self.judge(table())
        self.assertEqual(code, 0, said)
        for check in gate.GUARDED:
            self.assertIn(check, said)
            for step, why in gate.excuses(check).items():
                self.assertEqual(step in said, bool(why), step)

    def test_it_guards_the_four_journeys_and_the_command_walks_exactly_these(self):
        self.assertEqual(gate.GUARDED, ("E2E-1", "E2E-2", "E2E-3", "E2E-4"))
        self.assertFalse(any(run.JOURNEYS["E2E-3"].values()))
        self.assertIn(23, run.PARTS[2])
        said = subprocess.run([sys.executable, "-I", str(TOOLS / "journey_gate.py"), "--paths"], capture_output=True, text=True)
        self.assertEqual(said.stdout, "21 22 23 24\n")

    def test_it_names_the_steps_that_people_have_today_in_every_journey(self):
        said = subprocess.run([sys.executable, "-I", str(TOOLS / "journey_gate.py"), "--offered"], capture_output=True, text=True)
        self.assertEqual(json.loads(said.stdout), {check: [step for step, why in told.items() if why == ""]
                                                   for check, told in run.JOURNEYS.items()})

    def test_a_step_that_does_not_pass_is_red_and_named(self):
        for check in gate.GUARDED:
            offered = [at for at, why in enumerate(gate.excuses(check).values()) if not why]
            for at in offered:
                name = list(run.JOURNEYS[check])[at]
                # "NOT CONNECTED" too: a step that people have today went away.
                for word in ("FAIL", "NO RESULT", "NOT CONNECTED"):
                    with self.subTest(check=check, step=name, word=word):
                        self.red(f"{check}, {name}: {word}", table(**{check.replace("-", "_"): steps(check, **{f"at_{at}": word})}))

    def test_what_the_run_of_a_change_cannot_show_keeps_the_check_open(self):
        """The gate lets a change go on without these steps. The table does not close the check without them."""
        self.assertEqual({check: len(steps) for check, steps in gate.NOT_HERE.items()}, {"E2E-1": 1, "E2E-3": 5})
        for check, missing in gate.NOT_HERE.items():
            for step, why in missing.items():
                with self.subTest(step=step):
                    self.assertTrue(why)
                    self.assertEqual(run.JOURNEYS[check][step], "")  # run.py goes on asking for it
                    row = steps(check)
                    self.assertEqual((row["steps"][step], row["state"]), ("NOT CONNECTED", "NOT CONNECTED"))
                    hidden = table(**{check.replace("-", "_"): dict(row, state="PASS")})
                    self.red("", dict(hidden, passed=sorted([*hidden["passed"], check])))

    def test_first_day_reports_the_missing_step_and_looks_at_every_worker(self):
        import journey
        import app_workers
        import release_apps
        import v3home

        confined = [True]
        # Walk the path file with a preinstalled Home. The browser's place is taken by what it asks for the workers.
        program, opened = "Home's own screen and apps run in the worker without keys", []
        rows = [{"id": "run-0", "name": "home-desk", "status": "running"}]
        asked = ["people", "inbox", "chat-room", "library", "assistant", "wallet", "marketplace"]
        runs_as = {}

        def browser(_, script, *words, desktop_worker, app_worker, **more):
            self.assertEqual(script, "journey-first-day.mjs")
            rows[1:] = []
            desktop_worker(opening="run-0")
            for app in asked:
                rows.append({"id": f"run-{app}", "name": runs_as.get(app, app), "status": "running"})
                app_worker(app=app, run=f"run-{app}")
            opened.append(more["size"])

        def walk():
            return runpy.run_path(str(TOOLS / "path-21-first-day.py"))["case"].rows["E2E-1"]
        home = mock.Mock()
        home.install.return_value = home
        with tempfile.TemporaryDirectory() as folder, mock.patch.dict(os.environ, V3_WORK=folder), \
                mock.patch.object(v3home, "PAGES", v3home.PAGES), mock.patch.object(v3home.Case, "home", return_value=home), \
                mock.patch.object(release_apps, "record"), mock.patch.object(journey.Journey, "browser", browser), \
                mock.patch.object(app_workers, "apps", lambda _: rows), \
                mock.patch.object(app_workers, "lasting", lambda _: {at: "" for at, _ in enumerate(rows)}), \
                mock.patch.object(v3home, "confined", lambda _: confined[0]), \
                contextlib.redirect_stdout(io.StringIO()):
            # An installed app has its manifest in a folder of its name, wherever its source has it.
            home.data = Path(folder) / "data"
            for app in (HERE.parent / "capsules").iterdir():
                places = (app / "sealed", app.parent / "_next" / app.name, app, app / "app")
                source = next(filter(Path.is_file, (place / "capsule.json" for place in places)), None)
                if source:
                    (home.data / "capsules" / app.name).mkdir(parents=True)
                    shutil.copyfile(source, home.data / "capsules" / app.name / "capsule.json")
            state, _, told = run.with_steps("E2E-1", *walk(), Path(folder), None)
            self.assertEqual(opened, ["extras-desk", "extras-phone", "home-desk", "home-phone"])
            # run.py calls it a PASS only when the installed program was there.
            self.assertIn(f"E2E-1\t{program}\tPASS\t", Path(folder, "steps").read_text())
            # Each of these is a fault: a worker that nothing confines, an app that runs as another one, an app that
            # nobody looked at, and one that is a page again.
            confined[0] = None
            self.assertIn("cannot confirm the worker of home-desk", walk()[1])
            confined[0], runs_as["wallet"] = True, "library"
            self.assertIn("wallet is not running for the screen", walk()[1])
            runs_as.clear()
            asked.remove("inbox")
            self.assertIn("nobody looked at the worker of inbox", walk()[1])
            asked.append("inbox")
            (home.data / "capsules/library/capsule.json").write_text('{"execution": "web-projection"}')
            again = walk()
            self.assertEqual(again[0], "FAIL")
            self.assertIn("library is a page of Home again", again[1])
        faults = gate.faults_of(dict(check="E2E-1", state=state, steps=told, ran=True, start="home"))
        for step in gate.NOT_HERE["E2E-1"]:
            self.assertEqual(told[step], "NOT CONNECTED")
            self.assertFalse([fault for fault in faults if step in fault])

    def test_a_step_that_is_not_offered_yet_may_not_break_either(self):
        for check in gate.GUARDED:
            for at, (name, why) in enumerate(gate.excuses(check).items()):
                for word in ("FAIL", "NO RESULT") if why else ():
                    self.red(f"{check}, {name}: {word}", table(**{check.replace("-", "_"): steps(check, **{f"at_{at}": word})}))

    def test_a_step_that_works_now_has_to_lose_its_excuse(self):
        """Else it could break again tomorrow, and the excuse would still hold."""
        for check in gate.GUARDED:
            for at, (name, why) in enumerate(gate.excuses(check).items()):
                if why:
                    self.red(f"{check}, {name}: it works now", table(**{check.replace("-", "_"): steps(check, **{f"at_{at}": "PASS"})}))

    def test_a_journey_that_went_wrong_after_its_steps_is_red(self):
        for state in ("FAIL", "NO RESULT"):
            self.red(f"E2E-4: {state}: a program was left", table(E2E_4=dict(state=state, reason="a program was left")))
            # The steps can still look as this version can, with the deferred one "not connected".
            offered = steps("E2E-4")
            self.red(f"E2E-4: {state}: a program was left",
                     table(E2E_4=dict(offered, state=state, reason="a program was left")))
        # "Not offered" of the whole journey needs a step that says so.
        whole = dict(steps("E2E-1"), steps=dict.fromkeys(run.JOURNEYS["E2E-1"], "PASS"), state="NOT CONNECTED")
        self.red("E2E-1: NOT CONNECTED", table(E2E_1=whole))

    def test_nothing_tried_is_not_green(self):
        for check in gate.GUARDED:
            row = dict(ran=False, state="NOT CONNECTED", steps={}, start="none", reason="not run this time (--path)")
            self.red(f"{check}: it was not walked", table(**{check.replace("-", "_"): row}))
        self.red("there is no result", None)
        self.red("cannot be read", "")
        self.red("cannot be read", "[]")
        self.red("made by other tests", "{}")
        self.red("cannot be read", {name: value for name, value in table().items() if name != "rows"})

    def test_only_what_people_get_and_do_counts(self):
        self.red("the quick way", table(start="gateway", E2E_1=dict(start="gateway"), E2E_2=dict(start="gateway"),
                                        E2E_3=dict(start="gateway"), E2E_4=dict(start="gateway")))
        for build in ("quick", "given"):
            self.red("not what a release ships", table(build=build))
        # A journey with one Home has to start that one as a person does.
        self.red("E2E-1: its Home was not started as a person does", table(E2E_1=dict(start="home+second")))
        self.red("E2E-4: its Home was not started as a person does", table(E2E_4=dict(start="none")))

    def test_only_a_result_of_this_very_commit_and_these_very_tests_counts(self):
        self.red("another commit", table(), "f" * 40)
        self.red("another commit", table(), "")
        for commit in (f"{COMMIT}-dirty", "unknown (not a git checkout)"):
            self.red("does not say what was tested", table(commit=commit), commit)
        self.red("made by other tests", table(harness="0" * 64))
        self.red("other tests", table(schema="elastos.v3-acceptance/v3"))

    def test_friend_names_each_route_and_the_second_start_until_two_computers_try_them(self):
        for step in gate.NOT_HERE["E2E-3"]:
            with self.subTest(step=step):
                told = steps("E2E-3")
                told["steps"].pop(step)
                self.red("how the steps of E2E-3 ended", table(E2E_3=told))
        # A second Home on one computer is known to be open. When two computers try it, nothing excuses that start.
        with mock.patch.object(gate, "NOT_HERE", {}):
            self.red("E2E-3: its Home was not started as a person does", table(E2E_3=dict(start="home+second")))

    def test_a_table_that_hides_a_step_is_refused(self):
        told = steps("E2E-2")
        short = dict(list(told["steps"].items())[1:])
        self.red("how the steps of E2E-2 ended", table(E2E_2=dict(told, steps=short)))
        self.red("how the steps of E2E-2 ended", table(E2E_2=dict(steps("E2E-2", at_0="FAIL"), state="PASS")))

    def test_path_24_files_agent_keeps_the_quotes_that_rustc_needs(self):
        """Python reads the files agent's source. A quote that Python takes away leaves Rust that does not compile."""
        files = module("path_parts").of_path(24)["FILES"]
        self.assertIn(r'split("\"request_ids\":")', files)
        self.assertIn(r'contains("\"pending\"")', files)
        self.assertNotIn('split(""request_ids":")', files)
        self.assertNotIn('contains(""pending"")', files)

    def test_path_24_files_agent_keeps_its_one_right_to_hand_in_plans(self):
        """Each new ask for that right is a new card for the owner, and the agent would wait for it."""
        files = module("path_parts").of_path(24)["FILES"]
        self.assertEqual(files.count('ask("SUBMIT"'), 1)
        self.assertIn("async fn plan_call(grant: &Grant, params: String)", files)
        self.assertIn("async fn wait_plan(grant: &Grant, steps: &[String])", files)
        self.assertIn('let grant = ask("SUBMIT", "write").await?;', files.split("async fn run(")[1])

    def test_path_24_denies_the_third_report_with_one_press(self):
        """Home asks again only after a yes. The card of the third report may come while the first one goes."""
        walk = (HERE / "journey-agent-files.mjs").read_text()
        self.assertIn('listed(await maya.inbox(), "approve 4 steps")', walk)
        self.assertIn("await deny.click(WAIT);", walk)
        self.assertNotIn('answer(inbox, third', walk)

    def test_path_24_walks_the_library_of_today(self):
        """Library draws its own screen in a box. The parts of its former page are not there any more."""
        walk = (HERE / "journey-agent-files.mjs").read_text()
        self.assertFalse((HERE.parent / "capsules/library/browser").exists())
        for former in ("#library-shell", ".rename-input", "#footer-right", "data-empty-action"):
            self.assertNotIn(former, walk)
        self.assertLess(walk.index('libraryRow(library, "Q4").dblclick'), walk.index('waitForEvent("filechooser"'))


class BrowserStartupTest(unittest.TestCase):
    """Replay only the window events of the startup check, without an installed Home."""

    def setUp(self):
        import v3home
        with mock.patch.object(v3home, "PAGES", v3home.PAGES):
            self.walk = module("path_parts").of_path(32)
        self.start = ("https://ela.city/", False, "Browser")
        self.picture = (self.walk["SITE"], True, "Browser")
        self.finish = (self.walk["SITE"], True, "Example Domain")

    def replay(self, frames, accepted=True):
        owner, page = mock.Mock(), mock.Mock()
        owner.open.return_value = page
        frames = iter(frames)
        typed = []
        page.body.return_value = (None, None)

        def say(event):
            if "form_sent" in event:
                typed.append(page.body("start-progress")[0])
            return {"ok": {}} if accepted else {"refused": {"why": "conflict"}}

        def look():
            address, picture, title = next(frames)
            page.text.return_value = title
            parts = {"address": ("field", {"value": address})}
            if picture:
                parts["picture"] = ("surface", {"shows": "browser:1"})
                parts["menu"] = ("menu", {"items": [{"id": "menu-copy", "copies": address}]})
            elif address == self.start[0]:
                parts["start-progress"] = ("progress", {"label": "Opening \u2068ela.city\u2069"})
            page.windows = {0: {"title": title, "elements": {name: {"body": dict([part])} for name, part in parts.items()}}}
            page.body.side_effect = lambda name: parts.get(name, (None, None))
            return page.windows

        def see(words, **options):
            if words != "No page is open":
                while words not in page.text():
                    look()
            return page

        page.look.side_effect = look
        page.see.side_effect = see
        page.say.side_effect = say
        owner.home.until.side_effect = lambda check, seconds: any(check() for _ in range(8))
        self.walk["types_while_it_starts"](owner)
        self.assertEqual(typed, ["progress"])
        field = {"id": "address", "value": {"text": self.walk["SITE"]}}
        self.assertEqual(page.say.call_args_list, [
            mock.call({"window_shown": "wide"}), mock.call({"form_sent": ["address-form", [field]]})])

    def test_address_stays_until_the_title(self):
        self.replay([self.start, self.picture, self.finish])
        for title in ("Browser", "Example Domain"):
            with self.subTest(title=title), self.assertRaisesRegex(AssertionError, "Browser shows"):
                self.replay([self.start, self.picture, (self.start[0], True, title), self.finish])

    def test_refused_window_or_missed_start_proves_nothing(self):
        with self.assertRaisesRegex(AssertionError, "window_shown"):
            self.replay([self.start, self.picture, self.finish], accepted=False)
        with self.assertRaises(self.walk["NoResult"]):
            self.replay([self.picture, self.finish])


class CommandTest(unittest.TestCase):
    """scripts/ci-journeys.sh with stand-ins for the build and for the walk. The judge is the real one."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve() / "tree"
        (self.root / "scripts").mkdir(parents=True)
        shutil.copytree(TOOLS, self.root / "scripts/v3-acceptance", ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copy2(HERE / "ci-journeys.sh", self.root / "scripts")
        # It notes how it was called. A walk writes the table that lies ready for it: "red" on the runs named in the file red-runs.
        (self.root / "scripts/v3-installed-binary-acceptance.sh").write_text(f"""#!{sys.executable}
import json, os, sys
from pathlib import Path
root, words = Path(__file__).resolve().parent.parent, sys.argv[1:]
with (root / "calls").open("a") as calls:
    calls.write(json.dumps([words, os.environ.get("V3_BUILD"), os.environ.get("V3_START")]) + "\\n")
if "--build-only" in words:
    if (root / "no-build").exists(): sys.exit(9)
    file = Path(words[words.index("--hand-on") + 1])
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text("the programs")
    print("some other line")
    sys.exit(0)
out = Path(words[words.index("--out") + 1])
out.mkdir(parents=True, exist_ok=True)
walked = root / "walked"
walked.write_text(walked.read_text() + "x" if walked.exists() else "x")
number = str(len(walked.read_text()))
names = (root / "red-runs").read_text().split() if (root / "red-runs").exists() else []
silent = (root / "silent-runs").read_text().split() if (root / "silent-runs").exists() else []
if number not in silent:
    (out / "v3-acceptance.json").write_text((root / ("red.json" if number in names else "green.json")).read_text())
""")
        (self.root / "scripts/v3-installed-binary-acceptance.sh").chmod(0o755)
        (self.root / ".gitignore").write_text("*\n")
        # The walk asks git for this file before it builds.
        (self.root / "components.json").write_text("{}\n")
        for words in (("init", "-q"), ("add", "-f", "components.json"), ("commit", "-q", "-m", "made")):
            subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", *words], cwd=self.root,
                           check=True, capture_output=True)
        commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()
        # The harness of the copy: its acceptance script is the stand-in.
        said = subprocess.run([sys.executable, "-c", "import run; print(run.harness())"], cwd=self.root / "scripts/v3-acceptance",
                              check=True, capture_output=True, text=True).stdout.strip()
        (self.root / "green.json").write_text(json.dumps(table(commit=commit, harness=said)))
        (self.root / "red.json").write_text(json.dumps(table(commit=commit, harness=said, E2E_2=steps("E2E-2", at_4="FAIL"))))
        # A machine that has a browser.
        (self.root / "browser.js").write_text("")
        (self.root / "node").write_text("#!/bin/sh\n")
        (self.root / "node").chmod(0o755)

    def walk(self, *words, out=("out",), **more):
        env = {name: value for name, value in os.environ.items() if not name.startswith(("V3_", "GITHUB_")) and name != "CI"}
        env.update({"PATH": f"{self.root}:{env['PATH']}", "ELASTOS_PLAYWRIGHT_MODULE": str(self.root / "browser.js"),
                    "CARGO_TARGET_DIR": str(self.root / "target"), **more})
        env = {name: value for name, value in env.items() if value is not None}
        done = subprocess.run(["bash", str(self.root / "scripts/ci-journeys.sh"), *(str(self.root / name) for name in out), *words], env=env, cwd="/",
                              capture_output=True, text=True, timeout=120)
        calls = self.root / "calls"
        return done, [json.loads(line) for line in calls.read_text().splitlines()] if calls.exists() else []

    def test_it_builds_once_what_a_release_ships_and_walks_as_a_person(self):
        done, calls = self.walk("--times", "3")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("3 of 3 runs are green", done.stdout)
        self.assertEqual({(build, start) for _, build, start in calls}, {("shipped", "home")})
        journeys = ["--path", "21", "--path", "22", "--path", "23", "--path", "24"]
        build, *walks = [words for words, _, _ in calls]
        self.assertEqual((build[0], [word for word in build if word in journeys]), ("--build-only", journeys))
        self.assertEqual(len(walks), 3)
        sha256 = hashlib.sha256(b"the programs").hexdigest()
        for walk in walks:
            at = walk.index("--handed")
            self.assertEqual(walk[at + 1], build[build.index("--hand-on") + 1])
            self.assertEqual(walk[at + 2], sha256)
            self.assertEqual([word for word in walk if word in journeys], journeys)
            self.assertNotIn("--private", walk)

    def test_one_machine_builds_and_another_walks_every_journey_once_with_that_file(self):
        """Two jobs of ci.yml: neither needs the time of both."""
        file = self.root / "elsewhere/programs.tar"
        file.parent.mkdir()
        file.write_text("the programs of an earlier run")
        # The machine that builds walks nothing, so it needs no browser.
        done, calls = self.walk("--programs", str(file), out=(), ELASTOS_PLAYWRIGHT_MODULE="/nowhere/index.js", V3_START="home")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        journeys = ["--path", "21", "--path", "22", "--path", "23", "--path", "24"]
        self.assertEqual(calls, [[["--build-only", "--hand-on", str(file), *journeys], "shipped", None]])
        self.assertEqual(file.read_text(), "the programs")
        (self.root / "calls").unlink()
        sha256 = hashlib.sha256(b"the programs").hexdigest()
        done, calls = self.walk("--handed", str(file), sha256)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("1 of 1 runs is green", done.stdout)
        self.assertEqual(calls, [[["--out", str(self.root / "out/1"), "--handed", str(file), sha256, *journeys], "shipped", "home"]])
        self.assertTrue(file.exists())  # it belongs to whoever brought it
        (self.root / "calls").unlink()
        (self.root / "walked").unlink()
        (self.root / "red-runs").write_text("1")
        self.assertEqual(self.walk("--handed", str(file), sha256)[0].returncode, 1)

    def test_two_machines_build_a_share_each(self):
        journeys = ["--path", "21", "--path", "22", "--path", "23", "--path", "24"]
        file, sha256 = self.root / "programs.tar", hashlib.sha256(b"the programs").hexdigest()
        done, calls = self.walk("--programs", str(file), "--share", "helpers", out=())
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(calls, [[["--build-only", "--hand-on", str(file), "--share", "helpers", *journeys], "shipped", None]])
        (self.root / "calls").unlink()
        handed = ["--handed", str(file), sha256, "--handed", str(self.root / "more.tar"), "1" * 64]
        done, calls = self.walk(*handed)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(calls, [[["--out", str(self.root / "out/1"), *handed, *journeys], "shipped", "home"]])

    def test_a_build_that_fails_hands_nothing_on(self):
        (self.root / "no-build").write_text("")
        file = self.root / "programs.tar"
        file.write_text("the programs of an earlier run")
        done, calls = self.walk("--programs", str(file), out=())
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(len(calls), 1)
        self.assertFalse(file.exists())

    def test_without_a_number_it_walks_once(self):
        done, calls = self.walk()
        self.assertEqual((done.returncode, len(calls)), (0, 2), done.stdout + done.stderr)
        self.assertIn("1 of 1 runs is green", done.stdout)
        self.assertRegex(done.stdout, r"(?m)^journeys, run 1 of 1: this machine has \d+ GB of disk( and \d+ GB of memory)? free$")
        self.assertNotIn("after this red run", done.stdout)

    def test_one_red_run_is_red_and_the_others_still_run(self):
        for name, red in (("red-runs", "2"), ("silent-runs", "1")):
            with self.subTest(name):
                for old in ("calls", "walked", "red-runs", "silent-runs"):
                    (self.root / old).unlink(missing_ok=True)
                (self.root / name).write_text(red)
                done, calls = self.walk("--times", "3")
                self.assertEqual((done.returncode, len(calls)), (1, 4), done.stdout + done.stderr)
                self.assertIn(f"2 of 3 runs are green. Red: {red}", done.stdout)
                self.assertEqual(done.stdout.count("after this red run: this machine has "), 1)

    def test_a_table_of_an_earlier_time_does_not_count(self):
        self.assertEqual(self.walk()[0].returncode, 0)
        (self.root / "silent-runs").write_text("2")
        done, _ = self.walk()
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn("there is no result", done.stdout + done.stderr)

    def test_a_build_that_fails_walks_nothing(self):
        (self.root / "no-build").write_text("")
        old = self.root / "target/v3-journeys/programs.tar"
        old.parent.mkdir(parents=True)
        old.write_text("the programs of a run that was stopped")
        done, calls = self.walk()
        self.assertFalse(old.exists())
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(len(calls), 1)

    def test_a_machine_without_a_browser_stops_before_the_build(self):
        for ci in (None, "true"):
            done, calls = self.walk(ELASTOS_PLAYWRIGHT_MODULE="/nowhere/index.js", CI=ci)
            self.assertNotEqual(done.returncode, 0)
            self.assertEqual(calls, [])
            self.assertIn("lacks", done.stderr)

    def test_what_the_tests_saw_is_kept_only_on_request_and_never_in_ci(self):
        done, calls = self.walk("--private")
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("--private", calls[-1][0])
        (self.root / "calls").unlink()
        done, calls = self.walk("--private", CI="true")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(calls, [])

    def test_wrong_words_are_refused(self):
        sha256 = "0" * 64
        for words in (("--times", "0"), ("--times", "two"), ("--times",), ("--fast",), ("--handed",), ("--handed", "programs.tar"),
                      ("--handed", "programs.tar", "0123"), ("--handed", "--times", sha256), ("--programs", "programs.tar")):
            done, calls = self.walk(*words)
            self.assertEqual((done.returncode, calls), (2, []), words)
            self.assertIn("--times N", done.stderr)
            self.assertNotIn("pipefail", done.stderr)  # what it says ends where its code begins
        for words in ((), ("--programs",), ("--programs", "--times"), ("--programs", "programs.tar", "--times", "2"),
                      ("--programs", "programs.tar", "--share", "releases"), ("--programs", "programs.tar", "--share")):
            done, calls = self.walk(*words, out=())
            self.assertEqual((done.returncode, calls), (2, []), words)
            self.assertIn("--programs FILE", done.stderr)


if __name__ == "__main__":
    unittest.main()
