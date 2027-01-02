"""Exercise the installed walks with local answers, including faults that used to pass."""
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent / "v3-acceptance"))
import notes_service
import v3home
from path_parts import of_path


class Walks(unittest.TestCase):
    def setUp(self):
        pages = mock.patch.object(v3home, "PAGES", ())
        pages.start()
        self.addCleanup(pages.stop)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def test_service_has_a_target_even_before_the_other_home_starts(self):
        maker = mock.Mock(folder=self.root, port=17021)
        maker.run.return_value = "{}"
        other = SimpleNamespace(data=self.root, port=None)
        project = self.root / notes_service.SERVICE
        (project / "src").mkdir(parents=True)
        (project / "service.json").write_text("{}")
        (project / "main.rs.first").write_text('            "recall" => { }\n            _ => Err(')
        for version, port in (("0.1.0", 17021), ("0.2.0", 8090)):
            notes_service.build_service(maker, version, other)
            code = (project / "src/main.rs").read_text()
            self.assertIn(f'TcpStream::connect("127.0.0.1:{port}")', code)
            other.port = 8090
        maker.port = other.port = None
        with self.assertRaisesRegex(AssertionError, "port"):
            notes_service.build_service(maker, "0.1.0", other)

    def test_local_catalogue_even_when_nobody_publishes(self):
        check = of_path(18)["in_no_list"]
        home = mock.Mock()
        home.app.side_effect = lambda path, *a, **kw: SimpleNamespace(
            status=200 if path.endswith("/capsules") else 404, text='{"capsules":[]}')
        home.get.return_value = SimpleNamespace(status=404, text="web_projection_removed: services")
        catalogue = {"capsules": [{"name": "system"}]}
        home.ok.side_effect = {"/api/apps/home/summary": {"targets": [{"target": "system"}]},
                               "/api/capsules/catalog": catalogue}.__getitem__
        check(home)
        for names in (["system", "services"], []):
            catalogue["capsules"] = [{"name": name} for name in names]
            with self.subTest(names=names), self.assertRaisesRegex(AssertionError, "Sharing"):
                check(home)

    def test_install_error_has_to_explain_the_refusal(self):
        for number, check, app, resource in (
                (17, "another_app_gets_nothing", "asks-people", "localhost://people/app/*"),
                (18, "another_app_cannot", "sharing-reader", "localhost://services/offers")):
            walk = of_path(number)[check]
            project = self.root / app
            (project / "src").mkdir(parents=True)
            (project / "capsule.json").write_text("{}")
            home = mock.Mock(folder=self.root)
            home.command.return_value = (0, "", "")
            reason = f'bundle_asks_for_another_apps_data: "{resource}" is not this app\'s own folder'
            wide = f'bundle_ask_too_wide: the ask for "{resource}" covers a whole scheme'
            for refusal in (reason, wide):
                home.install_app.return_value = (False, refusal)
                walk(home)
            unrelated = f'could not write manifest containing "{resource}"'
            for error in (f"disk full at {app}/dist/bundle", unrelated, "other_" + reason,
                          reason.replace(resource, resource + "-other")):
                home.install_app.return_value = (False, error)
                with self.subTest(app=app, error=error), self.assertRaisesRegex(AssertionError, "another reason"):
                    walk(home)
            if number == 17:
                home.command.return_value = (1, "", reason)
                walk(home)
                home.command.return_value = (1, "", unrelated)
                with self.subTest(app=app, stage="build"), self.assertRaisesRegex(AssertionError, "another reason"):
                    walk(home)

    def test_guest_reads_both_finished_lists(self):
        walk = of_path(29)
        library = walk["Library"]
        home = mock.Mock(origin="home")
        home.until.side_effect = lambda sign, seconds=600: any(sign() for _ in range(10))

        def open_app(path, body=None):
            if not body:
                return {"browser_state": {"localhost_root": "owner"}}
            return dict(attach_kind="screen", app="library", run="uri" if "uri" in body["query"] else "first", app_token="t")

        home.ok.side_effect = open_app

        def look(app):
            app.after += 1
            loading = app.after < 6
            names = [] if loading else folders[app.run]
            rows = {key: {"version": 1, "rows": {}} for key in ("places", "files")}
            rows["files"]["rows"] = {i: {"cells": [[{"text": name}]]} for i, name in enumerate(names)}
            empty = "Loading…" if loading else "This folder is empty."
            elements = {key: {"body": {"rows": dict(version=1, total=len(item["rows"]), empty=empty)}}
                        for key, item in rows.items()}
            app.windows = {0: dict(elements=elements, rows=rows)}

        with mock.patch.object(walk["library_app"], "person", return_value=home), \
                mock.patch.multiple(library, look=look, did=mock.DEFAULT, press=mock.DEFAULT,
                                    write_name=mock.DEFAULT, told=mock.DEFAULT):
            folders = {"first": ["Mine"], "uri": ["Mine"]}
            walk["somebody_else"](home)
            for where, shown, why in (("first", ["Mine", "notes.md"], "guest sees"), ("first", [], "Mine"),
                                      ("uri", ["Mine", "notes.md"], "address"),
                                      ("uri", [], "Mine")):
                with self.subTest(where=where, shown=shown), mock.patch.dict(folders, {where: shown}), \
                        self.assertRaisesRegex(AssertionError, why):
                    walk["somebody_else"](home)

    def test_pad_must_move_the_game(self):
        walk = of_path(31)
        screen = mock.Mock()
        seen = SimpleNamespace(points={})
        screen.key.side_effect = lambda *args: seen.points.update(menu=True)

        class AtPause(Exception):
            """End the fixture at the first press after the pad."""

        screen.press.side_effect = AtPause

        def play():
            try:
                walk["with_everything"](None)
            except AtPause:
                screen.press.assert_called_once_with("pause")

        def draw(watcher, count):
            if held == 1 << 13 and count >= 6 and works:
                watcher.points.update(choice=2)

        def did(event):
            nonlocal held
            if "pad" in event:
                held = event["pad"][1]["buttons"]

        screen.did.side_effect = did
        for works in (True, False):
            held = 0
            seen.points.clear()
            screen.reset_mock()
            with self.subTest(works=works), mock.patch.dict(
                    walk, Screen=lambda *_: screen, plays=lambda *_: (seen, 60), after=draw,
                    lasting=mock.Mock(side_effect=[[], [123]]), confined=lambda _: True):
                if works:
                    play()
                    self.assertEqual((held, seen.points.get("choice")), (0, 2))
                else:
                    with self.assertRaisesRegex(AssertionError, "game pad"):
                        play()


if __name__ == "__main__":
    unittest.main()
