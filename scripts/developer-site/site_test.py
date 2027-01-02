#!/usr/bin/env python3
"""Whether the tools of the developer site notice what they are for. Each test breaks one thing and looks for the words.

  python3 scripts/developer-site/site_test.py
"""
import contextlib
import io
import json
import os
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import build
import check
import pages
import refusals
import rust_words
import walk
import sealed_builder
import ten_minutes
import app_journey
from pages import Wrong

SOURCE = r'''
//! A "comment with three words" says nothing.
#[doc = "neither does this attribute"]
pub const WHY: &str = "a constant that is said";
fn ends(name: &str) -> Result<(), String> {
    tracing::warn!("a line in the log");
    /* "a block /* in a block */ comment" */
    let _letter = '"';
    let _life: &'static str = r#"a "raw" text here"#;
    Err(format!("the part {name} is \
                 not \"here\"")).or_else(|_: String| Err("short".into()))?;
    code("bundle_unsigned")
}
#[cfg(test)]
mod tests { fn t() { panic("words of a test only"); } }
#[cfg(not(test))]
fn shipped() { bail!("said in the shipped program"); }
#[cfg(all(test, unix))]
fn one() -> &'static str { "said to a tester only" }
fn last() -> &'static str { "the last one counts" }
'''


class Words(unittest.TestCase):
    def test_binary_headers_are_distinct_from_readable_bytes(self):
        source = r'b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"; b"the program ended"; "invalid_screenshot"'
        self.assertEqual(rust_words.sentences(source), [("the program ended", 1), ("invalid_screenshot", 1)])

    def test_what_a_person_can_be_told_is_found_and_nothing_else(self):
        said = [text for text, _ in rust_words.sentences(SOURCE)]
        self.assertEqual(said, ["a constant that is said", 'a "raw" text here', 'the part {name} is not "here"', "bundle_unsigned",
                                "said in the shipped program", "the last one counts"])
        self.assertEqual(dict(rust_words.sentences(SOURCE))["a constant that is said"], 4)

    def test_every_source_file_that_speaks_can_be_read(self):
        self.assertGreater(len(refusals.spoken()), 1000)

    def test_a_filled_in_name_is_one_sign(self):
        self.assertEqual(refusals.plain('{code}: {why:?} and {{"a": {n}}}'), '…: … and {"a": …}')


class Refusals(unittest.TestCase):
    LIST = "== Group\nabout Words.\n= Title\nsays it is … here\nwhy Because.\ndo Move it.\n"

    def test_a_new_a_gone_and_an_idle_sentence_are_each_named(self):
        said = {"it is … here": ["a.rs:1"], "a new refusal comes": ["a.rs:2"], "[package] name = x and more": ["a.rs:3"]}
        listed = {"it is … here": {}, "nobody says this": {}}
        aside = {"[package] name = x and …": "a file", "gone from the source": "old"}
        self.assertEqual(refusals.compare(said, listed, aside),
                         (["a new refusal comes"], ["nobody says this"], ["gone from the source"]))

    def test_the_real_list_misses_a_sentence_as_soon_as_the_source_has_it(self):
        real = refusals.spoken()
        with mock.patch.object(refusals, "spoken", lambda: {**real, "a planted refusal here": ["build_cmd.rs:1"]}):
            self.assertEqual(refusals.problems(), ["build_cmd.rs:1: the page of refusals lacks 'a planted refusal here'"])
        gone = "Publish a newer app version: raise `version` in capsule.json and build again"
        with mock.patch.object(refusals, "spoken", lambda: {text: at for text, at in real.items() if text != gone}):
            self.assertEqual(refusals.problems(), [f"docs/developers/refusals.txt: no source file says {gone!r} any more"])

    def test_each_refusal_of_a_plans_file_is_seen_and_on_the_page(self):
        said = refusals.spoken()
        listed = {text for _, _, entries in refusals.groups() for entry in entries for text in entry["says"]}
        for name in ("elastos-server/src/api/gateway_inspect_actions/plan_files.rs",
                     "elastos-server/src/resource_bridge/principal_file.rs"):
            source = (refusals.CRATES / name).read_text()
            codes = {text for text, _ in rust_words.sentences(source) if text.startswith("plan_file_")}
            self.assertTrue(codes, name)
            for code in sorted(codes):
                self.assertTrue(any(at.startswith(f"elastos/crates/{name}:") for at in said.get(code, [])), code)
                self.assertIn(code, listed)
        for code in ("plan_file_link", "plan_file_moved", "plan_file_replaced", "plan_file_not_there",
                     "plan_file_too_large"):
            self.assertIn(code, listed)

    def test_an_entry_says_what_and_why_and_what_to_do(self):
        self.assertEqual(refusals.groups(self.LIST)[0][2][0]["do"], "Move it.")
        for word in ("says", "why", "do"):
            half = "\n".join(line for line in self.LIST.splitlines() if not line.startswith(f"{word} "))
            with self.assertRaisesRegex(Wrong, f"has no {word}"):
                refusals.groups(half)


class Pages(unittest.TestCase):
    def read(self, text):
        return pages.read("start", f"# Title\n{text}\n")

    def test_a_block_that_does_not_say_how_it_is_proven_is_refused(self):
        for info in ("", "sh", "bash run", "text", "rust", "sh run says", "sh run part=x"):
            with self.subTest(info), self.assertRaises(Wrong):
                self.read(f"```{info}\nelastos\n```")
        self.assertEqual(self.read("```sh run\nelastos\n```").blocks()[0].kind, "run")

    def test_a_shown_file_is_the_file(self):
        block, = self.read("```rust from=examples/developers/timer/lib.rs part=sleep\n```").blocks()
        self.assertTrue(block.text.startswith("async fn on_event"), block.text)
        self.assertIn(block.text.splitlines()[1].strip(), (walk.EXAMPLES / "timer/lib.rs").read_text())
        for wrong in ("from=gone.rs", "from=examples/developers/timer/lib.rs part=gone", "from=../outside.rs"):
            with self.subTest(wrong), self.assertRaises(Wrong):
                self.read(f"```rust {wrong}\n```")
        with self.assertRaises(Wrong):
            self.read("```rust from=examples/developers/timer/lib.rs\nmy own words\n```")

    def test_a_piece_of_an_interface_is_whole(self):
        text = "interface a { x: func(); }\ninterface ab {\n  record r { y: u8 }\n  send: async func(to: string)\n    -> u8;\n}\n"
        self.assertEqual(pages.item_of(text, "interface a", "here"), "interface a { x: func(); }\n")
        self.assertEqual(pages.item_of(text, "record r", "here"), "record r { y: u8 }\n")
        self.assertEqual(check.functions(text), ["a.x", "ab.send"])
        self.assertEqual(check.cases("variant v { one(tuple<a, b>), %two, three-four(string) }"), {"v": ["one", "two", "three-four"]})


class Site(unittest.TestCase):
    TARGETS = {"start": {"here"}, "app": set()}

    def test_a_link_that_leads_nowhere_or_away_is_refused(self):
        for target in ("gone.md", "start.md#gone", "https://example.com/", "http://rustup.rs", "javascript:x", "../other.md"):
            with self.subTest(target), self.assertRaises(Wrong):
                build.link(target, "docs/developers/app.md:1", self.TARGETS)
        self.assertEqual(build.link("start.md#here", "docs/developers/app.md:1", self.TARGETS), "start.html#here")
        self.assertEqual(build.link("#here", "docs/developers/start.md:1", self.TARGETS), "#here")

    def test_words_are_words_and_no_marks_of_a_page(self):
        made = build.words('a & `<b>` **strong `x`** "q"', "docs/developers/app.md:1", self.TARGETS)
        self.assertEqual(made, 'a &amp; <code>&lt;b&gt;</code> <strong>strong <code>x</code></strong> "q"')
        for wrong in ("<b>x</b>", "a ` b", "a ** b", "[x](a b)"):
            with self.subTest(wrong), self.assertRaises(Wrong):
                build.words(wrong, "docs/developers/app.md:1", self.TARGETS)

    def test_a_changed_page_and_an_added_file_are_noticed(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(build, "SITE", Path(folder) / "site"):
            build.write(build.site(), build.SITE)
            self.assertEqual(check.the_site_is_built(), [])
            (build.SITE / "start.html").write_text("other")
            (build.SITE / "counter.js").write_text("1")
            self.assertEqual([line.split()[0] for line in check.the_site_is_built()],
                             ["website/elastos/developers/counter.js", "website/elastos/developers/start.html"])

    def test_a_script_and_a_file_from_elsewhere_are_noticed(self):
        real = build.site()
        for planted in ('<script src="a.js"></script>', '<img src="https://a.example/pixel.gif">', '<p onclick="x()">',
                        '<link rel="stylesheet" href="//a.example/x.css">'):
            page = real["start.html"].replace(b"</main>", planted.encode() + b"</main>")
            with self.subTest(planted), mock.patch.object(build, "site", lambda page=page: {**real, "start.html": page}):
                self.assertTrue(check.nothing_comes_from_elsewhere())

    def test_one_build_is_like_the_next(self):
        self.assertEqual(build.site(), build.site())


class Checks(unittest.TestCase):
    def with_page(self, name, text):
        read = pages.read
        return mock.patch.object(pages, "read", lambda asked, given=None: read(asked, text if asked == name and given is None else given))

    def test_each_check_notices_what_it_is_for(self):
        for name, change, run, words in (
                ("limits", ("MAX_BLOCKS = 32", "MAX_BLOCKS = 33"), check.the_numbers_are_the_source, "MAX_BLOCKS is 32, not 33"),
                ("limits", ("build time | 2 MiB", "build time | 3 MiB"), check.the_numbers_are_the_source, "perf-budgets.json is 2 MiB"),
                ("interface-core", ("## random.fill", "## random"), check.every_call_has_an_example, "no heading random.fill"),
                ("interface-messaging", ("lib.rs part=send", "lib.rs part=keep"), check.every_call_has_an_example, "no program calls inbox.send"),
                ("interface-core", ("| `conflict` |", "| `other` |"), check.every_call_has_an_example, "explain conflict of bus-error"),
                ("index", ("## Scope of these pages", "## Your Carrier"), check.the_words_are_plain, "'Carrier'"),
                ("index", ("`elastos --version`", "`elastos versoin`"), check.every_named_command_exists, "elastos versoin"),
                ("start", ("install.sh | bash", "install.sh | sh"), check.the_install_line_is_the_public_one, "docs/INSTALL.md says"),
                ("bus-v1", ("30 March 2027", "31 March 2027"), check.the_last_day_is_the_source, "until the end of 30 March 2027 (UTC)"),
                ("bus-v1", ("until the end of **30", "until **30"), check.the_last_day_is_the_source, "a day that is not"),
                ("start", ("it is in `publisher`", "it is there"), check.what_stays_is_said, "does not name `publisher`"),
                ("start", ("<!-- new files in the ElastOS folder: publisher -->", ""), check.what_stays_is_said, "no walk looks"),
                ("app", ("<!-- walk: app -->", ""), check.every_block_is_walked, "nobody walks"),
                ("app", ("<!-- press: got-0 -->", "<!-- pres: got-0 -->"), check.every_block_is_walked, "does not know"),
                ("examples", ("examples/developers/bare/lib.rs", "examples/hello/src/lib.rs"), check.every_program_is_proven, "examples/hello"),
                ("interface-ui", ("<!-- example: blocks -->", ""), check.every_program_is_proven, "examples/developers/blocks: no walk builds it")):
            text = (pages.SOURCE / f"{name}.md").read_text()
            self.assertIn(change[0], text, name)
            with self.subTest(words), self.with_page(name, text.replace(*change)):
                found = run()
                self.assertTrue(any(words in line for line in found), found)

    def test_the_build_refusal_must_be_found_and_explain_the_limit(self):
        text = refusals.LIST.read_text()
        for before, after, words in (
                ("of 2 MiB.", "of 3 MiB.", "explain the finished app limit of 2 MiB"),
                ("This app is too large.", "This app exceeds the limit.", "missing the finished app size refusal")):
            self.assertIn(before, text)
            groups = refusals.groups(text.replace(before, after))
            with self.subTest(before), mock.patch.object(refusals, "groups", return_value=groups):
                found = check.the_numbers_are_the_source()
                self.assertTrue(any("refusals.txt" in line and words in line for line in found), found)

    def test_another_build_limit_in_the_budget_is_missed_on_both_pages(self):
        file = "elastos/perf-budgets.json"
        budget = json.loads((check.ROOT / file).read_text())
        budget["standard_app_package_mib"] = 3
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(check, "ROOT", Path(folder)):
            (check.ROOT / file).parent.mkdir()
            (check.ROOT / file).write_text(json.dumps(budget))
            found = check.the_numbers_are_the_source()
        for name in ("limits.md", "refusals.txt"):
            self.assertTrue(any(name in line and "3 MiB" in line for line in found), found)

    def test_another_day_in_the_source_is_missed_on_both_pages(self):
        file = "elastos-common/src/manifest.rs"
        source = (refusals.CRATES / file).read_text().replace('"2027-03-31"', '"2027-05-01"')
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / file).parent.mkdir(parents=True)
            (Path(folder) / file).write_text(source)
            with mock.patch.object(refusals, "CRATES", Path(folder)):
                found = check.the_last_day_is_the_source()
        for name in ("bus-v1", "refusals"):
            self.assertIn(f"docs/developers/{name}.md does not say 'until the end of 30 April 2027 (UTC)'", found)

    def test_the_pages_as_they_are_pass(self):
        self.assertEqual([line for one in check.CHECKS for line in one()], [])


class FirstApp(unittest.TestCase):
    def test_rust_project_names_and_manifest_names_are_distinct(self):
        start = (pages.SOURCE / "start.md").read_text().split("elastos capsule init my-app")[0]
        for rule in ("lowercase letter", "64", "digit", "hyphen"):
            self.assertIn(rule, start)
        manifest = (pages.SOURCE / "manifest.md").read_text()
        self.assertIn("letter or digit", manifest)
        self.assertIn("capsule init", manifest.split("| `name` |")[1].splitlines()[0])

    def test_library_table_names_the_calls_the_examples_use(self):
        rows = {row[0]: row[1] for kind, table, _ in pages.read("interfaces").items
                if kind == "table" for row in table[1]}
        for title, app, method in (("Sleep", "timer", "sleep"), ("Write a file, use a service", "diary", "call"),
                                   ("Messages", "postcard", "send_message"), ("Messages", "postcard", "on_message")):
            with self.subTest(method):
                self.assertIn(f"`{method}`", rows[title])
                self.assertIn(method, (walk.EXAMPLES / app / "lib.rs").read_text())
        self.assertNotIn("does not write, send messages or sleep", (pages.SOURCE / "index.md").read_text())

    def test_timer_uses_the_library_clock(self):
        page = pages.read("interface-core")
        example = next(b for b in page.blocks() if b.words.get("part") == "sleep")
        self.assertIn("home.sleep(1_000).await", example.text)
        export = (refusals.CRATES / "elastos-capsule-os/src/export.rs").read_text()
        self.assertIn("clock::sleep_until_ms(until).await", export)
        example.text = example.text.replace("home.sleep(", "other.sleep(")
        read = pages.read
        with mock.patch.object(pages, "read", lambda name: page if name == "interface-core" else read(name)):
            self.assertTrue(any("clock.sleep-until-ms" in line for line in check.every_call_has_an_example()))

    def test_a_write_test_shows_the_answer_and_the_call(self):
        page = pages.read("test")
        example = next(b.text for b in page.blocks() if b.words.get("part") == "write-test")
        self.assertLess(example.index("home.answers"), example.index("drive("))
        self.assertIn("home.calls", example)
        self.assertIn("app.screen()", example)

    def test_file_operations_point_to_the_package_that_provides_them(self):
        core = (pages.SOURCE / "interface-core.md").read_text()
        self.assertIn("files.md#by-name-with-the-package-for-files", core)
        package = (pages.ROOT / "elastos/wit/packages/webspace-0.1/package.wit").read_text()
        for method in ("list", "remove"):
            self.assertIn(f"`{method}`", core)
            self.assertIn(f"{method}: async func(", package)

    def test_catalog_command_distinguishes_news_from_installation(self):
        section = (pages.SOURCE / "commands.md").read_text().split("## elastos catalog refresh")[1].split("```")[0]
        for word in ("hour", "Inbox", "install"):
            self.assertIn(word, section)

    def test_linux_prerequisites_before_rust_setup(self):
        needs = (pages.SOURCE / "start.md").read_text().split("```sh setup")[0]
        for word in ("Linux", "C compiler", "`cc`", "sudo apt install build-essential"):
            self.assertIn(word, needs)

    def test_installed_rust_uses_the_target_step_from_the_page(self):
        setup, = [block for block in pages.read("start").blocks() if block.kind == "setup"]
        target = "rustup target add wasm32-unknown-unknown"
        self.assertIn(f"`{target}`", (pages.SOURCE / "start.md").read_text())
        for fresh, command in ((False, "rustup target list --installed"), (True, setup.text)):
            reader = walk.Walk.__new__(walk.Walk)
            reader.machine = mock.Mock(fresh=fresh)
            reader.run = mock.Mock()
            reader.output = "aarch64-apple-darwin\nwasm32-unknown-unknown\n"
            reader.timed = []
            reader.step(pages.read("start"), ("code", setup, setup.line))
            reader.run.assert_called_once_with(command)
            self.assertEqual(reader.timed[0][2], command.strip())
            if not fresh:
                reader.run.reset_mock()
                reader.output = "wasm32-unknown-unknown-extra\n"
                with self.assertRaisesRegex(walk.NoResult, target):
                    reader.step(pages.read("start"), ("code", setup, setup.line))
                reader.run.assert_called_once_with(command)
                self.assertEqual(len(reader.timed), 1)

    def test_timed_page_starts_from_a_folder_with_only_elastos(self):
        with tempfile.TemporaryDirectory() as place, mock.patch.dict(os.environ, HOME=place):
            programs = Path(place) / "release"
            programs.mkdir()
            (programs / "elastos").write_bytes(b"this release")
            (programs / "elastos").chmod(0o700)

            def first_page(reader, name):
                self.assertEqual(name, "start")
                self.assertEqual(walk.files(reader.folder).keys(), {reader.you.elastos.relative_to(reader.folder)})
                self.assertEqual(reader.you.elastos.read_bytes(), b"this release")
                raise StopIteration

            with mock.patch.object(ten_minutes, "NewMachine") as machine, mock.patch.object(walk.Walk, "page", first_page):
                machine.return_value.settings.return_value = {"PATH": "/usr/bin:/bin"}
                with self.assertRaises(StopIteration):
                    ten_minutes.prove(programs, fresh=False, place=place)

    def test_only_the_release_binary_reaches_a_new_developer(self):
        with tempfile.TemporaryDirectory() as place, mock.patch.dict(os.environ, V3_BIN=place):
            source = Path(place) / "elastos"
            source.write_bytes(b"this release")
            source.chmod(0o700)
            for other in ("bundle-cid", "elastos-component-worker"):
                (source.parent / other).write_bytes(b"another program")

            def check(program, folder, data):
                copied = Path(program.elastos)
                self.assertEqual([p for p in folder.rglob("*") if p.is_file()], [copied])
                self.assertFalse(copied.samefile(source))
                self.assertEqual(copied.read_bytes(), source.read_bytes())
                self.assertTrue(os.access(copied, os.X_OK))
                self.assertEqual(Path(program.env["HOME"]), folder / "home")

            app_journey.with_new_developer(check, place=place, binary_only=True)


class Reader(unittest.TestCase):
    """The parts of a walk that need no program."""

    def reader(self, output=""):
        made = walk.Walk.__new__(walk.Walk)
        made.values, made.output, made.where = {}, output, "page.md:1"
        return made

    def test_postcard_pins_the_project_package_before_building(self):
        reader = self.reader("test result: ok. 1 passed")
        with tempfile.TemporaryDirectory() as folder:
            reader.folder = Path(folder)
            project = reader.folder / "work/postcard"
            package = project / "wit/messaging-0.1/package.wit"

            def run(command):
                if command == "elastos capsule init postcard":
                    (project / "src").mkdir(parents=True)
                    package.parent.mkdir(parents=True)
                    package.write_bytes((pages.ROOT / "elastos/wit/packages/messaging-0.1/package.wit").read_bytes())
                    (project / "capsule.json").write_text('{"wit_interfaces":{"elastos:core@0.1":"core"}}')
                elif command.startswith("elastos capsule build"):
                    pins = json.loads((project / "capsule.json").read_text())["wit_interfaces"]
                    self.assertEqual(pins, {"elastos:core@0.1": "core", "elastos:messaging@0.1": walk.v3home.sha(package)})
                    raise StopIteration

            reader.run = run
            with self.assertRaises(StopIteration):
                walk.example(reader, "postcard")

    def test_start_changes_the_button_and_checks_its_label(self):
        page, reader = pages.read("start"), self.reader()
        with tempfile.TemporaryDirectory() as folder:
            reader.here = Path(folder)
            source = reader.here / "src/lib.rs"
            source.parent.mkdir()
            source.write_bytes((pages.ROOT / "elastos/crates/elastos-server/src/init/starter.rs.in").read_bytes())
            for block in page.blocks():
                if block.kind in ("replace", "with"):
                    reader.block(block)
            self.assertIn('page.button("increment", "Add ten")?', source.read_text())
            self.assertIn("saturating_add(10)", source.read_text())
            self.assertIn("fn a_press_adds_ten()", source.read_text())
            self.assertIn("assert_eq!(app.presses, 10)", source.read_text())
        screen, = [value for kind, value, _ in page.items if kind == "do" and value.startswith("screen: My first app")]
        self.assertIn("Add ten", screen.split(" | "))

    def test_the_publisher_previews_the_built_list_before_offering_it(self):
        page = pages.read("publish")
        commands = [line for b in page.blocks() if b.kind in ("run", "preview") for line in b.text.splitlines()]
        start = commands.index("elastos capsule build")
        self.assertEqual(commands[start + 1:start + 3], ["elastos capsule sign", "elastos capsule dev"])
        self.assertIn("screen: Shopping | Add something", [v for k, v, _ in page.items if k == "do"])
        self.assertIn("stop the preview", [v for k, v, _ in page.items if k == "do"])
        receipts = [b for b in page.blocks() if b.kind == "says" and "bundle_cid" in b.text]
        self.assertEqual(len(receipts), 2)
        for receipt in receipts:
            self.assertIn("bundle_cid:     <published-id>", receipt.text)

    def test_friend_needs_the_published_id_before_installing(self):
        reader, friend = self.reader(), mock.Mock()
        reader.home = lambda name: friend
        reader.offer = mock.Mock(return_value=("market", dict(bundle_cid="published", announcement={})))
        with self.assertRaisesRegex(walk.Astray, "nobody can know <published-id>"):
            reader.do("the friend installs: lists | 1.0.0")
        friend.app.assert_not_called()

    def test_friend_gets_the_published_bundle(self):
        install, installed = [value for kind, value, _ in pages.read("publish").items
                              if kind == "do" and value.startswith(("the friend installs:", "the friend has:"))]
        for offers, active in ((["other"], "published"), (["published", "other"], "published"),
                               (["published"], "other"), (["published"], "published")):
            with self.subTest(offers=offers, active=active):
                reader, friend = self.reader(), mock.Mock()
                reader.values["published-id"] = "published"
                reader.home = lambda name: friend
                reader.offer = mock.Mock(side_effect=[("market", dict(bundle_cid=cid, announcement={})) for cid in offers])
                reader.approve_publisher = mock.Mock()
                friend.app.side_effect = [mock.Mock(status=409, json={"code": "publisher_trust_required"})] * (len(offers) - 1) + [
                    mock.Mock(status=200)]
                friend.ok.return_value = {"apps": [dict(app_name="lists", active_version="1.0.0", active_cid=active)]}
                if "other" in offers or active == "other":
                    with self.assertRaises(walk.Astray):
                        reader.do(install)
                        reader.do(installed)
                else:
                    reader.do(install)
                    reader.do(installed)
                self.assertEqual(reader.values["published-id"], "published")
                self.assertEqual(friend.app.call_count, offers.count("published"))

    def test_builder_preparation_uses_the_pin_in_the_project(self):
        pin = json.loads((pages.ROOT / "tools/capsule-builder/builder-pin.json").read_text())
        commands = pages.read("commands")
        setup, = [block for block in commands.blocks() if block.kind == "setup"]
        self.assertIn(f"rustup toolchain install {pin['rust_channel']} --target {pin['target']}", setup.text)
        self.assertIn(pin["builder_image"], setup.text)
        self.assertIn(f"pull --platform={pin['platform']}", setup.text)
        self.assertIn("cargo fetch --locked", setup.text)
        self.assertIn("rustc -vV", setup.text)
        reader = self.reader("host: x86_64-unknown-linux-gnu")
        reader.run = mock.Mock()
        self.assertIn("prepare the builder", [value for kind, value, _ in pages.read("test").items if kind == "do"])
        reader.do("prepare the builder")
        self.assertEqual(reader.run.call_args.args[0], setup.text)
        with self.subTest("changed setup after the builder was checked"), mock.patch.object(pages, "read", return_value=commands):
            reader.builder_pin = pin
            setup.text += "\necho changed"
            with self.assertRaisesRegex(walk.Astray, "the setup commands differ from the pinned builder"):
                reader.do("prepare the builder")

    def test_path_34_saves_the_test_page_build(self):
        reader = self.reader()
        reader.page = lambda name: reader.values.update({"bundle-id": "built", "component": "program"})
        with tempfile.TemporaryDirectory() as folder, mock.patch.dict(os.environ, V3_WORK=folder), \
                mock.patch.object(check, "CHECKS", []), mock.patch.object(walk, "walks", return_value={"test": ["test"]}), \
                mock.patch.object(walk, "reader", return_value=contextlib.nullcontext(reader)), \
                mock.patch.object(sealed_builder, "ask"), mock.patch.object(sys, "path", sys.path.copy()), \
                mock.patch.object(walk.v3home.signal, "signal"), mock.patch.object(walk.v3home, "browser_node", return_value=None), \
                contextlib.redirect_stdout(io.StringIO()):
            runpy.run_path(str(pages.ROOT / "scripts/v3-acceptance/path-34-developer-pages.py"))
            self.assertEqual(json.loads((Path(folder) / "tested.json").read_text()),
                             {"bundle_cid": "built", "component_sha256": "program"})

    def test_path_34_still_needs_the_public_pages_after_the_installed_walk(self):
        folder = pages.ROOT / "scripts/v3-acceptance"
        neutral = runpy.run_path(str(folder / "run.py"))["neutral"]
        reader = self.reader()
        reader.page = mock.Mock()
        absent = "site has no developer pages yet, and no link to them"
        passed = f"PASS {len(pages.ORDER)} public pages"
        with tempfile.TemporaryDirectory() as work, mock.patch.object(check, "CHECKS", []), \
                mock.patch.dict(os.environ, V3_WORK=work), \
                mock.patch.object(walk, "walks", return_value={"start": ["start"]}), \
                mock.patch.object(walk, "reader", return_value=contextlib.nullcontext(reader)), \
                mock.patch.object(sealed_builder, "ask"), mock.patch.object(sys, "path", sys.path.copy()), \
                mock.patch.object(walk.v3home.signal, "signal"), mock.patch.object(walk.v3home, "browser_node", return_value="stub"), \
                mock.patch.object(subprocess, "run") as command:
            for code, out, error, state in ((4, "", absent, "NOT CONNECTED"), (4, "", "", "FAIL"),
                                            (3, "", "offline", "NO RESULT"), (1, "", "changed page", "FAIL"),
                                            (0, "PASS 1 public pages", "", "FAIL"), (0, passed, "", "PASS")):
                with self.subTest(code=code, error=error, out=out), contextlib.redirect_stdout(io.StringIO()) as output:
                    command.return_value = subprocess.CompletedProcess([], code, out, error)
                    runpy.run_path(str(folder / "path-34-developer-pages.py"))
                    tag, check_name, verdict, why = output.getvalue().strip().split("\t")
                    self.assertEqual((tag, check_name, verdict), ("RESULT", "CC-2-SITE", state))
                    self.assertEqual(command.call_args.args[0][2:], list(pages.ORDER))
                    if state == "NOT CONNECTED":
                        self.assertIn("installed program", why)
                        words = neutral(verdict, why, check_name, None)
                        for word in ("release", "developer pages", "link"):
                            self.assertIn(word, words)
                        self.assertNotIn(absent, words)
                    if code == 3:
                        self.assertTrue(why.startswith("[service] "))
        self.assertNotIn("release", neutral("NOT CONNECTED", "this commit has no developer pages", "CC-2-SITE", None))

    def test_path_34_checks_the_builder_before_installing_and_reuses_it(self):
        path = pages.ROOT / "scripts/v3-acceptance/path-34-developer-pages.py"
        neutral = runpy.run_path(str(path.with_name("run.py")))["neutral"]
        pin = json.loads(sealed_builder.PIN.read_text())
        reader = self.reader()
        reader.page = lambda name: reader.do("prepare the builder")
        reader.run = mock.Mock(side_effect=walk.v3home.NoResult("stop after setup"))
        with tempfile.TemporaryDirectory() as folder, mock.patch.dict(os.environ, V3_WORK=folder), \
                mock.patch.object(check, "CHECKS", []), mock.patch.object(walk, "walks", return_value={"test": ["test"]}), \
                mock.patch.object(walk, "reader", return_value=contextlib.nullcontext(reader)) as open_reader, \
                mock.patch.object(sealed_builder, "ask") as ask, mock.patch.object(sys, "path", sys.path.copy()), \
                mock.patch.object(walk.v3home.signal, "signal"):
            for kind, failure in (("builder", walk.v3home.Outside("builder", "missing")),
                                  ("tool", walk.v3home.Outside("tool", "missing")),
                                  ("builder", subprocess.TimeoutExpired("rustc", 300))):
                ask.side_effect = failure
                with contextlib.redirect_stdout(io.StringIO()) as output:
                    runpy.run_path(str(path))
                self.assertIn(f"RESULT\tCC-2-SITE\tNO RESULT\t[{kind}] ", output.getvalue())
                open_reader.assert_not_called()
                if kind == "builder":
                    words = neutral("NO RESULT", output.getvalue().split("\t")[-1], "CC-2-SITE", None, kinds=[kind])
                    self.assertIn("Docker or Podman", words)
                    self.assertIn("pinned", words)
            ask.reset_mock(side_effect=True)
            with contextlib.redirect_stdout(io.StringIO()):
                runpy.run_path(str(path))
            ask.assert_called_once_with(pin, Path(folder))
            reader.run.assert_called_once_with(
                f"RUSTUP_TOOLCHAIN={pin['rust_channel']} cargo fetch --locked --manifest-path Cargo.toml")

    def test_only_the_builder_gets_the_host_engine_settings(self):
        settings = dict(HOME="/real", XDG_RUNTIME_DIR="/run/user/1", XDG_DATA_HOME="/real/data",
                        DOCKER_HOST="unix:///run/docker.sock", DOCKER_CONFIG="/real/docker", CONTAINER_HOST="ssh://engine")
        home = mock.Mock(folder=Path("/test"), data=Path("/test/data/elastos"),
                         env=dict(HOME="/test", XDG_DATA_HOME="/test/data", PATH="/tools"))
        with mock.patch.dict(os.environ, dict(settings, PATH="/host", PYTHONPATH="private"), clear=True), \
                mock.patch.object(walk.subprocess, "run", return_value=mock.Mock(returncode=0, stdout="")) as run, \
                mock.patch.object(Path, "mkdir"):
            reader = walk.Walk(lambda _: home)
            reader.run("elastos capsule build --hermetic", builder=True)
            env = run.call_args.kwargs["env"]
            self.assertEqual({key: env.get(key) for key in settings}, settings)
            self.assertEqual(env["PATH"], "/test/data/elastos/bin:/host")
            self.assertEqual((env["TMPDIR"], env["HERE_FILE"]), ("/test", "/test/.here"))
            self.assertNotIn("PYTHONPATH", env)
            reader.run("elastos capsule build")
            self.assertEqual(run.call_args.kwargs["env"], dict(home.env, PATH="/test/data/elastos/bin:/tools", HERE_FILE="/test/.here"))

    def test_two_hermetic_builds_check_the_same_cid_and_component(self):
        blocks = pages.read("test").blocks()
        builds = [i for i, block in enumerate(blocks) if block.kind == "run" and "--hermetic" in block.text]
        self.assertEqual(len(builds), 2)
        made = self.reader()
        made.run = mock.Mock()
        record = json.loads((pages.ROOT / "tools/capsule-builder/macos-receipt.json").read_text())
        result = {key: record[key] for key in ("builder_image", "builder_source_sha256", "bundle_cid",
                                                "component_sha256", "wasm_std_tree_sha256")}
        result["bundle_dir"] = "/tested/dist/bundle"
        for i in builds:
            self.assertIn("elastos capsule build --hermetic --replace --json", blocks[i].text)
            self.assertEqual(blocks[i + 1].kind, "says")
            made.output = json.dumps(result, sort_keys=True, separators=(",", ":"))
            made.block(blocks[i])
            made.block(blocks[i + 1])
        self.assertEqual(made.run.call_count, 2)
        good = made.output
        for key in ("component_sha256", "bundle_cid"):
            self.assertIn(result[key], made.values.values())
            made.output = good.replace(result[key], result[key][:-2] + "aa")
            with self.assertRaisesRegex(walk.Astray, f"the two builds differ in {key}"):
                made.block(blocks[builds[1]])
            with self.assertRaises(walk.Astray):
                made.block(blocks[builds[1] + 1])
            made.output = good.replace(result[key], "")
            with self.assertRaises(walk.Astray):
                made.block(blocks[builds[1]])

    def test_same_version_shows_the_full_refusal(self):
        message, = [text for text, _ in rust_words.sentences(
            (refusals.CRATES / "elastos-server/src/app_catalog.rs").read_text()) if text.startswith("Publish a newer")]
        block, = [b for b in pages.read("updates").blocks() if b.kind == "says" and "Publish a newer" in b.text]
        self.reader(f"Error: {message}").block(block)
        self.assertEqual(block.text.strip(), f"Error: {message}")

    def test_withdrawal_leaves_the_offer_list_empty(self):
        blocks = pages.read("withdraw").blocks()
        self.reader("Withdrawn: lists 1.2.0\nYou offer no app now.").block(blocks[1])

    def test_earlier_withdrawals_print_each_published_id(self):
        made = self.reader()
        made.values.update({"published-id": "first", "second-id": "second"})
        blocks = pages.read("withdraw").blocks()
        for name, cid in made.values.items():
            i, = [i for i, block in enumerate(blocks) if block.kind == "run" and f"<{name}>" in block.text]
            self.assertIn("--unlisted", blocks[i].text)
            made.output = f"Withdrawn: {cid}\nYou offer no app now."
            made.block(blocks[i + 1])
            self.assertIn(f"Withdrawn: <{name}>", blocks[i + 1].text)

    def test_the_output_is_compared_line_by_line_and_values_are_noted_down(self):
        made = self.reader("Signed.\n  id:   baf1\n  key: did:key:z6Mk\nfile: /a b/c\n")
        made.says("Signed.\n  id: <app-id>\n…\nfile: <place>\n")
        self.assertEqual(made.values, {"app-id": "baf1", "place": "/a b/c"})
        self.assertEqual(made.fill('open "<place>" <app-id>'), 'open "/a b/c" baf1')
        made.output = "id: baf2\n"
        for wrong in ("id: <app-id>", "id: baf", "Signed.", "id: baf2\nid: baf2"):
            with self.subTest(wrong), self.assertRaises(walk.Astray):
                made.says(wrong)
        made.output = "You offer:\n b 2\n a 1\n"
        with self.assertRaises(walk.Astray):
            made.says("a 1\nb 2")
        made.says("a 1\nb 2", any_order=True)
        with self.assertRaises(walk.Astray):
            made.says("a 1\nc 3", any_order=True)
        with self.assertRaisesRegex(walk.Astray, "nobody can know <other>"):
            made.fill("<other>")

    def test_a_screen_is_read_as_a_person_reads_it(self):
        nodes = [{"kind": "heading", "level": 1, "spans": [{"style": "plain", "text": "Starter"}]},
                 {"kind": "paragraph", "spans": [{"style": "plain", "text": "Note: "}, {"style": "strong", "text": "hello"}]},
                 {"kind": "table", "headers": ["Name"], "rows": [["note"]]},
                 {"action": "increment", "disabled": False, "kind": "button", "spans": [{"style": "plain", "text": "Add one"}]}]
        self.assertEqual(walk.reads(nodes), ["Starter", "Note: hello", "Name", "note", "Add one"])

    def test_a_change_of_a_file_has_to_fit_once(self):
        with tempfile.TemporaryDirectory() as folder:
            made = self.reader()
            made.here = Path(folder)
            (made.here / "a.rs").write_text("one\ntwo\ntwo\n")
            made.replace("a.rs", "one\n", "1\n")
            self.assertEqual((made.here / "a.rs").read_text(), "1\ntwo\ntwo\n")
            for wrong in ("one", "two"):
                with self.subTest(wrong), self.assertRaises(walk.Astray):
                    made.replace("a.rs", wrong, "x")
            (made.here / "a.json").write_text('{"a": {"b": 1}, "c": [1]}')
            made.values["n"] = "2"
            made.merge("a.json", '{"a": {"d": <n>}, "c": [3]}')
            self.assertEqual(json.loads((made.here / "a.json").read_text()), {"a": {"b": 1, "d": 2}, "c": [3]})

    def test_only_new_files_in_the_named_folder_are_as_the_page_says(self):
        look = walk.Walk.DO["new files in the ElastOS folder"]
        with tempfile.TemporaryDirectory() as folder:
            made, data = self.reader(), Path(folder)
            made.you = mock.Mock(data=data)
            (data / "config.toml").write_text("one")
            made.was = walk.files(data)
            with self.assertRaises(walk.Astray):
                look(made, "publisher")
            for name in ("publisher", "empty"):
                (data / name).mkdir()
            (data / "publisher/signing.key").write_text("key")
            look(made, "publisher")
            (data / "other.toml").write_text("new")
            with self.assertRaisesRegex(walk.Astray, "other.toml"):
                look(made, "publisher")
            (data / "other.toml").unlink()
            (data / "config.toml").write_text("three")
            with self.assertRaisesRegex(walk.Astray, "config.toml"):
                look(made, "publisher")

    def test_every_page_with_commands_belongs_to_a_walk(self):
        names = [name for names in walk.walks().values() for name in names]
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(walk.walks()["start"], ["start"])


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Python runs without assertions here, so no test could fail; unset PYTHONOPTIMIZE")
    unittest.main()
