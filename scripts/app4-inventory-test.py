"""Exercise APP-4 with an installed file tree and recorded events, without starting Home or a browser."""
import contextlib
import importlib.util
import json
import os
import shutil
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent
PATHS = SCRIPTS / "v3-acceptance"
sys.path.insert(0, str(PATHS))
import release_apps
import v3home

spec = importlib.util.spec_from_file_location("app4", next(PATHS.glob("path-19-*.py")))
app4 = importlib.util.module_from_spec(spec)
# Importing the check must never install or start anything.
with mock.patch.object(v3home.Case, "home", side_effect=AssertionError("started on import")):
    spec.loader.exec_module(app4)


class InstalledInventory(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.data = Path(tmp.name)
        self.home = SimpleNamespace(data=self.data, origin="fixture", platform_key=lambda: "linux-amd64", get=self.get)
        self.capsules = self.data / "capsules"
        self.served = set()
        self.csp = "default-src 'self'; frame-src 'none'"
        self.html = "<main>Home</main>"
        self.asked = []
        for name, role in {**app4.SEALED, **app4.TABS, "media-viewer": "viewer"}.items():
            self.package(name, role, "web-projection" if name in app4.TABS else "component")
        for game in app4.GAMES:
            self.package(game, "content", "data", viewer="gba-emulator",
                         requires=[{"kind": "capsule", "name": "gba-emulator"}])
        self.records(self.home)

    def package(self, name, role, execution, **more):
        folder = self.capsules / name
        folder.mkdir(parents=True, exist_ok=True)
        entry = "browser/index.html" if execution == "web-projection" else name + ".component.wasm"
        (folder / entry).parent.mkdir(exist_ok=True)
        (folder / entry).touch()
        (folder / "capsule.json").write_text(json.dumps(dict(name=name, role=role, execution=execution,
                                                            entrypoint=entry, runtime_abi="elastos.component/v1", **more)))

    def get(self, path):
        self.asked.append(path)
        if path == "/home/":
            return SimpleNamespace(status=200, text=self.html, headers={"Content-Security-Policy": self.csp})
        name = path.split("/")[2]
        return SimpleNamespace(status=200 if path in self.served else 404, text=f"web_projection_removed: {name}")

    def test_roles_are_distinct_from_packages(self):
        self.assertEqual(set(app4.SEALED), {"wallet", "wallet-walletconnect", "browser", "gba-emulator", "home-cli", "home-desk"})
        self.assertEqual(set(app4.TABS), {"creator", "custody", "elacity-player", "elacity-reader", "file-viewer"})
        result = app4.inventory(self.home)
        self.assertIn("6/6", result)
        self.assertIn("Wallet connects MetaMask and UniSat through Home's own page", result)
        self.assertNotIn("separate package", result)
        for name in ("wallet-metamask", "wallet-unisat"):
            self.assertNotIn(name, result)
            self.assertNotIn(name, app4.STEPS["home-desk"])
            self.assertNotIn(name, app4.MANUAL)
            self.assertIn(f"/apps/{name}/", self.asked)
            self.assertIn(f"/apps/{name}/extension-window.mjs", self.asked)
        self.assertIn("/apps/home-gui/desk.html", self.asked)
        self.assertIn("/apps/home-gui/screen.html", self.asked)

    def test_new_installed_page_is_a_failure_even_with_other_gaps(self):
        self.package("wallet", "app", "web-projection")
        for role in ("app", "viewer", "shell"):
            self.package("extra", role, "web-projection")
            with self.assertRaisesRegex(AssertionError, "extra"):
                app4.inventory(self.home)

    def test_component_with_a_page_is_a_failure(self):
        self.package("another", "viewer", "component")
        self.served.add("/apps/another/index.html")
        with self.assertRaisesRegex(AssertionError, "another"):
            app4.inventory(self.home)

    def test_systems_address_leads_to_home_and_shows_no_page_of_its_own(self):
        self.package("system", "app", "component")
        front = self.get("/home/")
        answers = {"/apps/system/": front}
        self.home.get = lambda path: answers.get(path) or self.get(path)
        self.assertIn("6/6", app4.inventory(self.home))
        for wrong in (SimpleNamespace(status=200, text="<main>System</main>", headers=front.headers),
                      SimpleNamespace(status=404, text=front.text, headers=front.headers)):
            answers["/apps/system/"] = wrong
            with self.subTest(status=wrong.status), self.assertRaisesRegex(AssertionError, "another page than Home"):
                app4.inventory(self.home)
        answers["/apps/system/"] = front
        for tail in ("index.html", "browser/index.html"):
            self.assertIn(f"/apps/system/{tail}", self.asked)
            self.served = {f"/apps/system/{tail}"}
            with self.subTest(tail=tail), self.assertRaisesRegex(AssertionError, "system is sealed"):
                app4.inventory(self.home)

    def test_chat_keeps_only_its_page_for_guests(self):
        self.package("chat-room", "app", "component")
        guests = self.capsules / "chat-room/guest/index.html"
        guests.parent.mkdir()
        guests.write_bytes(b"<main>Join a conversation</main>")
        rules = "default-src 'none'; script-src 'self'; frame-ancestors 'none'"
        page = v3home.Reply(200, guests.read_bytes(), {"Content-Security-Policy": rules})
        self.home.get = lambda path: page if path == "/apps/chat-room/" else self.get(path)
        self.assertIn("6/6", app4.inventory(self.home))
        for tail in ("index.html", "browser/index.html"):
            self.assertIn(f"/apps/chat-room/{tail}", self.asked)
            self.served = {f"/apps/chat-room/{tail}"}
            with self.assertRaisesRegex(AssertionError, "chat-room is sealed"):
                app4.inventory(self.home)
        self.served = set()
        for status, body, policy in ((404, guests.read_bytes(), rules), (200, b"<main>Chat</main>", rules),
                                     (200, guests.read_bytes(), "default-src 'self'; frame-ancestors 'none'"),
                                     (200, guests.read_bytes(), "default-src 'none'"),
                                     (200, guests.read_bytes(), rules + "; style-src 'unsafe-inline'")):
            page = v3home.Reply(status, body, {"Content-Security-Policy": policy})
            with self.subTest(status=status, body=body, policy=policy), \
                    self.assertRaisesRegex(AssertionError, "page for guests"):
                app4.inventory(self.home)

    def test_sealed_roles_cannot_add_a_page(self):
        for name in ("wallet", "browser", "home-cli", "home-desk", "gba-emulator", "media-viewer"):
            with self.subTest(name=name):
                path = self.capsules / name / "browser/index.html"
                path.parent.mkdir()
                path.touch()
                with self.assertRaisesRegex(AssertionError, name):
                    app4.inventory(self.home)
                path.unlink()

    def test_a_viewer_of_files_is_no_app(self):
        for name in ("gba-emulator", "media-viewer"):
            with self.subTest(name=name):
                self.package(name, "app", "component")
                with self.assertRaisesRegex(AssertionError, "has the wrong role"):
                    app4.inventory(self.home)
                self.package(name, "viewer", "component")

    def test_every_required_package_is_checked(self):
        for name, role in {**app4.SEALED, **app4.TABS, "media-viewer": "viewer"}.items():
            with self.subTest(name=name):
                path = self.capsules / name / "capsule.json"
                card = path.read_bytes()
                path.unlink()
                with self.assertRaisesRegex(v3home.NotConnected, name):
                    app4.inventory(self.home)
                path.write_bytes(card)

    def test_transition_steps_have_names(self):
        self.package("home-gui", "shell", "web-projection")
        self.package("wallet-walletconnect", "app", "web-projection")
        self.served.add("/apps/wallet-unisat/")
        self.html = "<iframe hidden></iframe>"
        self.csp = "frame-src 'none' https:"
        with self.assertRaises(v3home.NotConnected) as why:
            app4.inventory(self.home)
        for step in ("home-gui", "wallet-walletconnect", "wallet-unisat", "child frame", "frame-src"):
            self.assertIn(step, str(why.exception))

    def test_view_switch_is_a_specific_gap(self):
        for active, views in (("home-gui", ["home-desk"]), ("home-desk", ["home-cli"])):
            with self.assertRaisesRegex(v3home.NotConnected, "home-desk"):
                app4.desktop_choice(active, views)

    def test_obsolete_helper(self):
        build = self.data / "build"
        build.mkdir()
        (build / "shell").touch()
        with mock.patch.dict(os.environ, V3_BIN=str(build)), self.assertRaisesRegex(AssertionError, "build"):
            app4.inventory(self.home)
        (self.data / "bin").mkdir()
        (self.data / "bin/shell").symlink_to("missing")
        with self.assertRaisesRegex(AssertionError, "bin/shell"):
            app4.inventory(self.home)

    def test_complete_browser_steps_only(self):
        desk = app4.STEPS["home-desk"]
        self.assertLess(desk.index("reopen"), desk.index("saved layout"),
                        "the explicit layout reload belongs after the first lock and reopen")
        for view, steps in app4.STEPS.items():
            app4.verify_steps(view, list(steps))
            for index, step in enumerate(steps):
                with self.subTest(view=view, step=step), self.assertRaisesRegex(v3home.NotConnected, step):
                    app4.verify_steps(view, [*steps[:index], *steps[index + 1:]])
            with self.assertRaises(AssertionError):
                app4.verify_steps(view, [*steps, steps[0]])
        for name in app4.TABS:
            for action in ("cancel", "open", "return"):
                self.assertIn(f"{name} {action}", app4.STEPS["home-desk"])

    def test_404_alone_cannot_prove_a_retired_wallet_view(self):
        old = self.get
        self.home.get = lambda path: SimpleNamespace(status=404, text="missing") if "wallet-unisat" in path else old(path)
        with self.assertRaisesRegex(v3home.NotConnected, "wallet-unisat"):
            app4.inventory(self.home)

    def test_residual_view_even_without_a_manifest(self):
        view = self.capsules / "wallet-metamask/browser"
        view.mkdir(parents=True)
        (view / "extension-window.mjs").touch()
        with self.assertRaisesRegex(v3home.NotConnected, "wallet-metamask"):
            app4.inventory(self.home)

    def test_a_wallet_of_the_browser_has_no_package(self):
        for name in ("wallet-metamask", "wallet-unisat"):
            for role in ("app", "content"):
                for execution in ("web-projection", "component"):
                    with self.subTest(name=name, role=role, execution=execution):
                        self.package(name, role, execution)
                        with self.assertRaisesRegex(AssertionError, name):
                            app4.inventory(self.home)
                        shutil.rmtree(self.capsules / name)

    def test_wrong_player_and_extra_dependency(self):
        for needs in ([{"kind": "capsule", "name": "gba-emulator", "cid": "other"}],
                      [{"kind": "capsule", "name": name} for name in ("gba-emulator", "extra")]):
            self.package("gba-nonogram", "content", "data", requires=needs, viewer="gba-emulator")
            with self.assertRaisesRegex(AssertionError, "gba-nonogram"):
                app4.inventory(self.home)

    def test_local_screen_requires_all_launch_fields(self):
        opened = dict(launch_status="launched", attach_kind="screen", target="gba-nonogram",
                      app="gba-emulator", run="run", window=0, app_token="fixture")
        self.home.ok = lambda *_: opened
        for field in ("app", "window", "run", "app_token", "target", "launch_status"):
            value = opened.pop(field)
            with self.assertRaisesRegex(v3home.NotConnected, field):
                app4.Screen(self.home, "gba-nonogram")
            opened[field] = value
        opened["route"] = "/apps/home-gui/screen.html"
        with self.assertRaisesRegex(v3home.NotConnected, "gba-nonogram"):
            app4.Screen(self.home, "gba-nonogram")

    def test_game_close_and_reopen_for_each_game(self):
        visits = []
        def game(home, name):
            screen = mock.Mock(windows=[{"title": app4.GAMES[name]}])
            screen.name = "gba-emulator"
            visits.append((name, screen))
            return screen
        self.home.ok = mock.Mock(return_value=[{"ok": None}])
        with mock.patch.object(app4, "Screen", game):
            app4.installed_games(self.home)
        self.assertEqual([name for name, _ in visits], [v3home.SECOND] * 2 + ["gba-nonogram"] * 2)
        for (_, first), (_, second) in zip(visits[::2], visits[1::2]):
            first.press.assert_called_once_with("save.1")
            first.told.assert_called_once_with("State 1 saved")
            second.press.assert_called_once_with("load.1")
            second.told.assert_called_once_with("State 1 loaded")
            second.close.assert_called_once()

    def test_row_needs_every_journey_and_both_browser_reports(self):
        owner = mock.Mock(home=self.home)
        self.home.ok = mock.Mock(return_value={"targets": []})
        self.home.allow_guests = mock.Mock()
        self.home.passkey = SimpleNamespace(count=0)
        self.home.record = mock.Mock()
        self.home.origin, self.home.env, self.home.running = "fixture", {}, "installed"
        owner.for_browser.return_value = {}
        def answers(view, steps):
            return SimpleNamespace(returncode=0, stderr="", stdout="".join("PASS " + name + "\n" for name in steps))
        def run(omit=None):
            case = v3home.Case("APP-4")
            reports = [answers(view, [s for s in steps if s != omit]) for view, steps in app4.STEPS.items()]
            with mock.patch.object(app4.subprocess, "run", side_effect=reports), case.check("APP-4") as proven:
                proven(app4.journey(self.home))
            return case.rows["APP-4"]

        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.object(app4, "Person", return_value=owner))
            stack.enter_context(mock.patch.object(app4, "browser_node", return_value="fixture"))
            stack.enter_context(mock.patch.dict(os.environ, ELASTOS_PLAYWRIGHT_MODULE="fixture"))
            checks = [stack.enter_context(mock.patch.object(app4, name)) for name in
                      ("terminal", "new_desktop", "fresh_words", "nothing_left", "after_a_lock", "installed_games",
                       "library_files", "restart", "target_evidence")]
            state, proof = run()
            self.assertEqual(state, "PASS", proof)
            for check in checks:
                check.assert_called_once()
            for name in (*app4.SEALED, "MetaMask", "UniSat", *app4.TABS, "6/6"):
                self.assertIn(name, proof)
            for action in ("connect MetaMask in Wallet", "connect UniSat in Wallet", "custody cancel", "creator open", "file-viewer return", "reopen"):
                state, why = run(action)
                self.assertEqual(state, "NOT CONNECTED")
                self.assertIn(action, why)
            self.html = "<iframe></iframe>"
            self.assertEqual(run()[0], "NOT CONNECTED")
            self.package("sixth", "shell", "web-projection")
            self.assertEqual(run()[0], "FAIL")

    def test_candidate_and_manual_evidence(self):
        self.assertTrue({"real_phone_keyboard", "keyboard_only", "real_phone_return", "playback_lock_cleanup",
                         "spoken_labels", "safari_return", "audio", "input", "reconnect", "close",
                         "connect_metamask_in_wallet", "connect_unisat_in_wallet"} <= set(app4.MANUAL))
        report = self.data / "review.json"
        machine = self.data / "media.json"
        machine.write_text("{}")
        self.home.installed = lambda: "1" * 64
        review = dict(program_sha256=self.home.installed(), commit="2" * 40, recording_sha256="3" * 64,
                      checks=dict.fromkeys(app4.MANUAL, True), evidence=dict.fromkeys(app4.MANUAL, "observed in recording"))
        def write():
            report.write_text(json.dumps({"app4": {"linux-amd64": review}, "machine_artifact": {"path": str(machine)},
                                           "review_artifacts": [dict(kind="screen_recording", sha256="3" * 64)]}))
        audit = SimpleNamespace(returncode=0, stdout='{"ok": true, "product_provider_accepted": true}')
        with mock.patch.dict(os.environ, V3_APP4_MANUAL_UX=str(report), V3_COMMIT=review["commit"], V3_NODE="fixture"), \
                mock.patch.object(app4.subprocess, "run", return_value=audit) as command:
            with self.assertRaises(v3home.NotConnected):
                app4.target_evidence(self.home)
            write()
            app4.target_evidence(self.home)
            self.assertIn(str(app4.ROOT / "scripts/browser-objective-audit.mjs"), command.call_args.args[0])
            audit.returncode = 1
            with self.assertRaises(AssertionError):
                app4.target_evidence(self.home)
            for name in app4.MANUAL:
                review["checks"][name] = False
                write()
                with self.assertRaisesRegex(v3home.NotConnected, name):
                    app4.target_evidence(self.home)
                review["checks"][name] = True
            review["program_sha256"] = "4" * 64
            write()
            with self.assertRaisesRegex(v3home.NotConnected, "candidate"):
                app4.target_evidence(self.home)

    def records(self, home):
        data = home.data
        names = ("gba-emulator", *app4.GAMES)
        ledger = {str((data / "capsules" / name).resolve()): name + "-installed" for name in names}
        (data / "capsules/install-cids.json").write_text(json.dumps(ledger))
        rows = {name: dict(release_path=name + ".tar.gz", cid=name + "-archive", bundle_cid=name + "-installed")
                for name in names}
        (data / "components.json").write_text(json.dumps({
            "external": {name: {"platforms": {"*": row}} for name, row in rows.items()}}))
        publisher = data / "ElastOS/SystemServices/Publisher"
        publisher.mkdir(parents=True, exist_ok=True)
        records = [{"payload": dict(row, name=name, platform="*")} for name, row in rows.items()]
        receipt = publisher / "release.json"
        receipt.write_text(json.dumps({"payload": {"capsule_records_v2": records}}))
        return receipt, records

    def test_release_games_resolve_the_installed_emulator(self):
        games = (v3home.SECOND, "gba-nonogram")
        self.assertNotIn(v3home.SECOND, json.loads((SCRIPTS.parent / "components.json").read_text())["external"])
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            (data / "components.json").write_text('{"external": {}}')
            # Release mode needs the archive, but never computes a local pin from it.
            with tarfile.open(data / "gba-emulator.capsule.tar.gz", "w:gz") as archive:
                archive.add(SCRIPTS.parent / "capsules/gba-emulator/capsule.json", "gba-emulator/capsule.json")
            home = SimpleNamespace(data=data, folder=data, platform_key=lambda: "linux-amd64",
                                   env=dict(PATH=os.environ["PATH"], ARTIFACTS_DIR=tmp,
                                            ELASTOS_BUNDLE_CID_BIN=str(data / "unused")))
            # The runner of the paths names the machine's node; the publisher's script packs some apps with it.
            with mock.patch.dict(os.environ, V3_NODE=shutil.which("node") or ""):
                release_apps.install(home, games)
            installed = json.loads((data / "components.json").read_text())["external"]
            for game in games:
                self.assertEqual(installed[game]["platforms"]["*"]["release_path"], f"{game}.tar.gz")
                card = json.loads((data / "capsules" / game / "capsule.json").read_text())
                self.assertEqual(card["requires"], [{"name": "gba-emulator", "kind": "capsule"}])
            self.check_two_games(data, installed)
            self.check_records(home, games)

    def test_earlier_home_keeps_both_cartridges_for_save_migration(self):
        games = (v3home.SECOND, "gba-nonogram")
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(v3home, "PAGES", games), \
                mock.patch.object(v3home, "let_macos_check"), mock.patch.dict(os.environ, V3_BUILD="quick"):
            source = Path(tmp)
            (source / "elastos").write_bytes(b"fixture")
            home = v3home.Home(source)
            home.elastos.parent.mkdir(parents=True)
            installed = home.lay_out(source)["external"]
            for game in games:
                folder = home.data / installed[game]["install_path"]
                card = json.loads((folder / "capsule.json").read_text())
                self.assertTrue((folder / card["entrypoint"]).is_file())
            self.check_two_games(home.data, installed)

    def check_two_games(self, data, installed):
        """The second game has nothing in common with Nonogram that Home tells games apart by."""
        cards, roms = [], []
        for game in (v3home.SECOND, "gba-nonogram"):
            folder = data / installed[game]["install_path"]
            card = json.loads((folder / "capsule.json").read_text())
            self.assertEqual((card["name"], card["viewer"]), (game, "gba-emulator"))
            self.assertIn(app4.GAMES[game], card["description"])
            cards.append(card)
            roms.append((folder / card["entrypoint"]).read_bytes())
        for other in (lambda card: card["permissions"]["storage"], lambda card: card["entrypoint"], lambda card: card["name"]):
            self.assertNotEqual(*map(other, cards))
        self.assertFalse(roms[0] == roms[1], "both games are the same file")
        self.assertTrue(roms[0].startswith(roms[1]), "the second game is not Nonogram")

    def check_records(self, home, games):
        receipt, records = self.records(home)
        cards = {game: json.loads((home.data / "capsules" / game / "capsule.json").read_text()) for game in games}
        app4.check_games(home, cards)
        player, *others = records
        for bad in (others, [player, *records], [{"payload": dict(player["payload"], bundle_cid="other")}, *others],
                    records[:-1]):
            receipt.write_text(json.dumps({"payload": {"capsule_records_v2": bad}}))
            with self.assertRaises(AssertionError):
                app4.check_games(home, cards)
        receipt.write_text(json.dumps({"payload": {"capsule_records_v2": records}}))
        ledger = home.data / "capsules/install-cids.json"
        known = json.loads(ledger.read_text())
        known[str((home.data / "capsules/gba-emulator").resolve())] = "gba-emulator-archive"
        ledger.write_text(json.dumps(known))
        with self.assertRaisesRegex(AssertionError, "gba-emulator"):
            app4.check_games(home, cards)

    def test_acceptance_uses_release_packaging(self):
        for number in (19, 32, 33):
            with self.subTest(number=number):
                source = next(PATHS.glob(f"path-{number}-*.py")).read_text()
                self.assertIn("release_apps.install(", source)
                self.assertNotIn('unlink(missing_ok=True)', source)
                self.assertNotIn('shutil.rmtree(folder', source)


if __name__ == "__main__":
    unittest.main()
