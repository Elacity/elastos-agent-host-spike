#!/usr/bin/env python3
"""Plant each fault in a small workspace and see scripts/check-production-callers.py catch it."""
import contextlib
import importlib.util
import io
import json
import subprocess
import tempfile
import unittest
import unittest.mock
from pathlib import Path

spec = importlib.util.spec_from_file_location("callers", Path(__file__).with_name("check-production-callers.py"))
callers = importlib.util.module_from_spec(spec)
spec.loader.exec_module(callers)

SERVER = "elastos/crates/server/"
FILES = {
    SERVER + "Cargo.toml": '[package]\nname = "server"\n[dependencies]\nlib-a = { path = "../lib-a" }\n'
                           '[features]\ndefault = ["on"]\non = []\noff = []\n',
    SERVER + "src/main.rs": '''
        mod live;
        #[cfg(unix)]
        mod system { pub fn unix() {} }
        fn main() { live::start(); server::api::serve(); system::unix(); lib_a::used(); }
    ''',
    SERVER + "src/lib.rs": "pub mod api;\npub mod store;\n",
    SERVER + "src/live.rs": "use server::store::{self as kept, Vault};\npub fn start() { Vault::open().lock(); kept::sweep(); let w = \"worker-bin\"; }\n",
    SERVER + "src/api.rs": "pub fn serve() { helper() }\nfn helper() {}\n#[cfg(test)]\nmod tests { fn t() { super::serve() } }\n",
    SERVER + "src/store.rs": '''
        pub struct Vault;
        impl Vault { pub fn open() -> Self { Vault } pub fn lock(&self) {} }
        impl Drop for Vault { fn drop(&mut self) { wipe() } }
        fn wipe() {}
        pub fn sweep() {}
        const _: () = assert!(1 + 1 == 2);
    ''',
    "elastos/crates/lib-a/Cargo.toml": '[package]\nname = "lib-a"\n',
    "elastos/crates/lib-a/src/lib.rs": "pub fn used() {}\n",
    "components.json": '{"external": {"worker-bin": {}}}',
    callers.ALLOW: '{\n "about": "known",\n "allowed": {\n }\n}\n',
    callers.CONFIG: json.dumps({
        "shipped": ["elastos/crates/server"], "v3_files": [SERVER + "src/store.rs"],
        "entry_points": [{"check": "V3-1", "file": SERVER + "src/store.rs", "fn": "Vault::lock"},
                         {"check": "V3-2", "binary": "worker-bin",
                          "started_by": {"file": SERVER + "src/live.rs", "fn": "start"}}]}),
}


class CallersTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        for name, text in FILES.items():
            self.write(name, text)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def plant(self, name, old, new):
        text = (self.root / name).read_text()
        self.assertIn(old, text)
        self.write(name, text.replace(old, new))

    def check(self, *options):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = callers.main(["--root", str(self.root), *options])
        return code, out.getvalue()

    def caught(self, *words):
        code, out = self.check()
        self.assertEqual(code, 1, out)
        for word in words:
            self.assertIn(word, out)
        return out

    def test_connected_code_passes(self):
        self.assertEqual(self.check()[0], 0, self.check()[1])

    def test_an_entry_point_that_loses_its_caller_is_caught(self):
        self.plant(SERVER + "src/live.rs", "Vault::open().lock();", "Vault::open();")
        self.caught("entry-point: Vault::lock: V3-1", "unreachable-fn: Vault::lock")

    def test_a_caller_that_only_tests_reach_does_not_count(self):
        self.plant(SERVER + "src/live.rs", "Vault::open().lock();", "Vault::open();")
        self.plant(SERVER + "src/api.rs", "super::serve()", "server::store::Vault::open().lock()")
        self.caught("entry-point: Vault::lock")

    def test_a_block_the_release_never_runs_does_not_count(self):
        for dead in ("if cfg!(test) { Vault::open().lock(); }", 'if cfg!(feature = "off") { Vault::open().lock(); }',
                     "if cfg!(debug_assertions) { Vault::open().lock(); }", "if !cfg!(unix) { Vault::open().lock(); }"):
            with self.subTest(dead):
                self.write(SERVER + "src/live.rs", FILES[SERVER + "src/live.rs"].replace("Vault::open().lock();", dead))
                self.caught("entry-point: Vault::lock")
        kept = 'if cfg!(test) { kept::sweep(); } else { Vault::open().lock(); }'
        self.write(SERVER + "src/live.rs", FILES[SERVER + "src/live.rs"].replace("Vault::open().lock();", kept))
        self.assertEqual(self.check()[0], 0, self.check()[1])

    def test_a_program_that_is_not_built_calls_nothing(self):
        self.plant(SERVER + "src/live.rs", "Vault::open().lock();", "Vault::open();")
        self.write(SERVER + "src/tool.rs", "fn main() { server::store::Vault::open().lock() }\n")
        bins = ('[[bin]]\nname = "server"\npath = "src/main.rs"\n[[bin]]\nname = "tool"\npath = "src/tool.rs"\n')
        self.plant(SERVER + "Cargo.toml", "[dependencies]", bins + "[dependencies]")
        self.assertEqual(self.check()[0], 0, self.check()[1])
        built = (self.root / SERVER / "Cargo.toml").read_text()
        for needs in ('["off"]', "['off']", '["on",  # a comment\n  "off",\n]', "[\n'on', 'off']"):
            with self.subTest(needs):
                self.write(SERVER + "Cargo.toml", built.replace(
                    'src/tool.rs"\n', f'src/tool.rs"\nrequired-features = {needs}\n'))
                self.caught("entry-point: Vault::lock")
        self.write(SERVER + "Cargo.toml", built.replace(
            'src/tool.rs"\n', 'src/tool.rs"\nrequired-features = ["on"]\n'))
        self.assertEqual(self.check()[0], 0, self.check()[1])

    def test_a_new_public_function_that_only_tests_reach_is_reported(self):
        """In a file where something else is reached. It fails nothing until UNREACHED_BLOCKS is set."""
        self.plant(SERVER + "src/api.rs", "fn helper() {}", "fn helper() {}\npub mod probe {\n    pub fn report() {}\n"
                   "    #[test]\n    fn t() { report() }\n}")
        with unittest.mock.patch.object(callers, "UNREACHED_BLOCKS", False):
            code, out = self.check()
        self.assertEqual(code, 0, out)
        self.assertIn("report only: " + SERVER + "src/api.rs:4: new public function", out)
        self.write(callers.UNREACHED, "# known\n" + self.check("--unreached")[1])
        code, known = self.check()
        self.assertEqual((code, "new public function" in known), (0, False), known)
        # The same name in another module is another function.
        self.plant(SERVER + "src/api.rs", "\npub mod probe {", "\npub mod second { pub fn report() {} }\npub mod probe {")
        self.assertIn("1 new and 1 known", self.check()[1].replace("\n", " ")) if not callers.UNREACHED_BLOCKS else None
        self.plant(SERVER + "src/api.rs", "pub fn report() {}\n", "pub fn report() {}\n    pub fn another() {}\n")
        with unittest.mock.patch.object(callers, "UNREACHED_BLOCKS", True):
            self.caught("another")

    def test_naming_a_function_is_not_calling_it(self):
        self.plant(SERVER + "src/live.rs", "Vault::open().lock();", "Vault::open(); let _unused = Vault::lock;")
        self.caught("entry-point: Vault::lock", "fn-reference: lock")

    def test_a_renamed_entry_point_is_caught(self):
        self.plant(SERVER + "src/store.rs", "pub fn lock", "pub fn close")
        self.caught("entry-point: Vault::lock: V3-1: does not exist")

    def test_a_program_nobody_installs_or_starts_is_caught(self):
        self.write("components.json", '{"external": {}}')
        self.caught("entry-point: worker-bin: V3-2: not in components.json")
        self.write("components.json", FILES["components.json"])
        self.plant(SERVER + "src/live.rs", '"worker-bin"', '"other"')
        self.caught("start does not name this program")

    def test_a_program_is_not_connected_by_its_name_alone(self):
        config = json.loads(FILES[callers.CONFIG])
        config["entry_points"][1]["started_by"] = None
        self.write(callers.CONFIG, json.dumps(config))
        self.caught("no function that starts it is named")
        self.write(callers.CONFIG, FILES[callers.CONFIG])
        self.plant(SERVER + "src/main.rs", "live::start();", "")
        self.caught("start, which starts it, is not reached from main")

    def test_a_public_module_without_a_caller_is_caught(self):
        self.plant(SERVER + "src/lib.rs", "pub mod store;", "pub mod store;\npub mod island;")
        self.write(SERVER + "src/island.rs", "pub fn feature() { inner() }\nfn inner() {}\n")
        self.caught("dead-module: island: none of its 2 functions")

    def test_a_name_that_each_system_gives_to_its_own_module_reaches_both(self):
        self.write(SERVER + "src/first.rs", "pub fn run() { crate::first_part::go() }\n")
        self.write(SERVER + "src/second.rs", "pub fn run() {}\n")
        self.write(SERVER + "src/first_part.rs", "pub fn go() {}\n")
        modules = "mod first; mod second; mod first_part;\n"
        main = FILES[SERVER + "src/main.rs"].replace("fn main() {", "fn main() { here::run();")
        named = '#[cfg(target_os = "linux")]\nuse {};\n#[cfg(target_os = "macos")]\nuse {};\n'
        self.write(SERVER + "src/main.rs", modules + named.format("first as here", "second as here") + main)
        self.assertEqual(self.check()[0], 0, self.check()[1])
        self.write(SERVER + "src/main.rs", modules + named.format("first::run", "second::run")
                   + main.replace("here::run()", "run()"))
        self.assertEqual(self.check()[0], 0, self.check()[1])
        # A name that no system gives to a module leaves that module dead.
        self.write(SERVER + "src/main.rs", modules + "use second as here;\n" + main)
        self.caught("dead-module: first:", "dead-module: first_part:")
        # A module that only tests name stays dead too.
        self.write(SERVER + "src/main.rs", modules + "use second as here;\n#[cfg(test)]\nuse first as here;\n" + main)
        self.caught("dead-module: first:")

    def test_the_programs_allocator_is_reached_and_a_plain_static_is_not(self):
        self.write(SERVER + "src/blocks.rs", "pub struct Blocks;\nunsafe impl GlobalAlloc for Blocks { "
                   "unsafe fn alloc(&self) { mapped() } }\nfn mapped() {}\n")
        plain = "mod blocks;\nstatic A: blocks::Blocks = blocks::Blocks;\n"
        main = FILES[SERVER + "src/main.rs"]
        self.write(SERVER + "src/main.rs", plain + main)
        self.caught("dead-module: blocks")
        self.write(SERVER + "src/main.rs", plain.replace("static", "#[global_allocator]\nstatic") + main)
        self.assertEqual(self.check()[0], 0, self.check()[1])
        held = plain.replace("static", "#[cfg_attr(unix, global_allocator)]\nstatic")
        self.write(SERVER + "src/main.rs", held + main)
        self.assertEqual(self.check()[0], 0, self.check()[1])
        only_tests = plain.replace("static", "#[cfg_attr(test, global_allocator)]\nstatic")
        self.write(SERVER + "src/main.rs", only_tests + main)
        self.caught("dead-module: blocks")

    def test_a_crate_nobody_links_is_caught(self):
        self.write("elastos/crates/lib-b/Cargo.toml", '[package]\nname = "lib-b"\n')
        self.write("elastos/crates/lib-b/src/lib.rs", "pub fn feature() {}\n")
        self.caught("dead-crate: lib-b")

    def test_a_crate_for_modules_counts_only_while_a_module_uses_it_and_home_answers(self):
        self.write("elastos/crates/lib-b/Cargo.toml", '[package]\nname = "lib-b"\n')
        self.write("elastos/crates/lib-b/src/lib.rs", "pub fn feature() {}\n")
        self.write("examples/module.rs", "use lib_b::feature;\n")
        config = json.loads(FILES[callers.CONFIG])
        entry = {"crate": "elastos/crates/lib-b", "used_by": "examples/module.rs",
                 "answered_by": {"file": SERVER + "src/live.rs", "fn": "start"}}
        config["for_modules"] = [entry]
        self.write(callers.CONFIG, json.dumps(config))
        self.assertEqual(self.check()[0], 0, self.check()[1])
        self.write("examples/module.rs", "// It once used lib_b::feature.\n")
        self.caught("dead-crate: lib-b")
        self.write("examples/module.rs", "use lib_b::feature;\n")
        entry["answered_by"]["fn"] = "nobody"
        self.write(callers.CONFIG, json.dumps(config))
        self.caught("dead-crate: lib-b")

    def test_a_library_that_a_program_brings_counts_only_while_the_program_loads_it(self):
        self.write("elastos/crates/lib-b/Cargo.toml", '[package]\nname = "lib-b"\n')
        self.write("elastos/crates/lib-b/src/lib.rs", "mod inner;\npub extern \"C\" fn enter() { inner::work() }\n")
        self.write("elastos/crates/lib-b/src/inner.rs", "pub fn work() {}\n")
        config = json.loads(FILES[callers.CONFIG])
        config["loaded"] = [{"crate": "elastos/crates/lib-b", "exports": ["enter"],
                             "loaded_by": {"file": SERVER + "src/live.rs", "fn": "start"}}]
        self.write(callers.CONFIG, json.dumps(config))
        self.assertEqual(self.check()[0], 0, self.check()[1])
        self.write("elastos/crates/lib-b/src/lib.rs", "mod inner;\npub extern \"C\" fn enter() {}\n")
        self.caught("dead-module: inner")
        self.write("elastos/crates/lib-b/src/lib.rs", "mod inner;\npub extern \"C\" fn enter() { inner::work() }\n")
        config["loaded"][0]["loaded_by"]["fn"] = "nobody"
        self.write(callers.CONFIG, json.dumps(config))
        self.caught("dead-crate: lib-b")

    def test_tricks_that_quiet_the_compiler_are_caught(self):
        for planted, rule in (
                ("fn idle() {}\nconst _: fn() = idle;", "fn-reference: idle"),
                ("#[allow(dead_code)]\nfn idle() {}", "allow-dead-code: idle"),
                ("#[cfg_attr(not(test), allow(dead_code))]\nfn idle() {}", "allow-dead-code: idle"),
                ('#[cfg(all(test, unix))]\npub mod vault_service { }', "test-only-item: vault_service"),
                ('#[cfg(all(test, unix))]\npub fn feature() {}', "test-only-item: feature"),
                ('#[cfg(feature = "off")]\npub fn feature() {}', "feature-gated: feature"),
                ('pub fn on() -> bool { cfg!(feature = "off") }', "feature-gated: on"),
                ("struct A { b_did: u8 }\nimpl A { fn b_did(&self) {} fn parts(self) { let _ = self.b_did(); } }",
                 "discard: A::parts"),
                ("fn parts(record: R) { let _carried = (record.name, record.signature); }", "discard: parts")):
            with self.subTest(planted):
                self.write(SERVER + "src/store.rs", FILES[SERVER + "src/store.rs"] + planted)
                self.caught(rule)

    def test_an_entry_point_cannot_be_replaced_by_a_copy_of_another(self):
        one, two = ({"check": "V3-1", "file": SERVER + "src/store.rs", "fn": name} for name in ("sweep", "wipe"))
        before = {"entry_points": [one, two], "v3_files": [], "shipped": []}
        self.assertEqual(list(callers.weaker(self.root, before, before)), [])
        self.assertEqual(len(list(callers.weaker(self.root, before, dict(before, entry_points=[one, one])))), 1)

    def test_an_entry_point_behind_an_off_feature_is_caught(self):
        config = json.loads(FILES[callers.CONFIG])
        config["entry_points"][0]["feature"] = "off"
        self.write(callers.CONFIG, json.dumps(config))
        self.caught("switched off: the shipped build leaves out the `off` feature")

    def allow(self, *keys, **entry):
        entry = entry or {"owner": "V3-1", "reason": "waits for its step"}
        body = ",\n".join(f"  {json.dumps(key)}: {json.dumps(entry)}" for key in keys)
        self.write(callers.ALLOW, '{\n "about": "known",\n "allowed": {\n' + body + ('\n' if body else '') + " }\n}\n")

    def test_the_list_needs_an_owner_and_a_reason_and_only_shrinks(self):
        self.plant(SERVER + "src/lib.rs", "pub mod store;", "pub mod store;\npub mod island;")
        self.write(SERVER + "src/island.rs", "pub fn feature() {}\n")
        key = f"dead-module {SERVER}src/island.rs island"
        self.allow(key, owner="", reason="later")
        self.caught("needs an owner and a reason")
        self.allow(key)
        self.assertEqual(self.check()[0], 0)
        self.plant(SERVER + "src/lib.rs", "\npub mod island;", "")  # fixed: the line must go
        self.caught("is fixed; remove its line")
        self.assertEqual(self.check("--prune")[0], 0)
        self.assertEqual(self.check()[0], 0, self.check()[1])

    def test_a_new_line_in_the_list_is_refused_against_the_base(self):
        def git(*args):
            subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false",
                            "-C", str(self.root), *args], check=True, capture_output=True)
        git("init", "-q")
        git("add", ".")
        git("commit", "-qm", "base")
        self.plant(SERVER + "src/lib.rs", "pub mod store;", "pub mod store;\npub mod island;")
        self.write(SERVER + "src/island.rs", "pub fn feature() {}\n")
        self.allow(f"dead-module {SERVER}src/island.rs island")
        self.assertEqual(self.check()[0], 0)
        code, out = self.check("--base", "HEAD")
        self.assertEqual(code, 1)
        self.assertIn("is a new line; connect the code instead", out)
        with self.assertRaises(SystemExit):
            self.check("--base", "no-such-commit")
        self.allow()
        self.plant(SERVER + "src/lib.rs", "\npub mod island;", "")
        self.assertEqual(self.check("--base", "HEAD")[0], 0, self.check("--base", "HEAD")[1])
        # The config must not get weaker either.
        config = json.loads(FILES[callers.CONFIG])
        for name, changed, words in (
                ("an entry point dropped", dict(config, entry_points=config["entry_points"][1:]), "fewer entry points"),
                ("a file dropped", dict(config, v3_files=[]), "no longer in v3_files"),
                ("a program nobody ships", dict(config, shipped=config["shipped"] + ["elastos/crates/lib-a"]),
                 "components.json does not ship it")):
            with self.subTest(name):
                self.write(callers.CONFIG, json.dumps(changed))
                if name.startswith("a program"):
                    self.write("elastos/crates/lib-a/src/main.rs", "fn main() {}\n")
                self.assertIn(words, self.check("--base", "HEAD")[1])

    def test_a_dead_file_may_be_exchanged_for_its_unreached_functions_only(self):
        def git(*args):
            subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false",
                            "-C", str(self.root), *args], check=True, capture_output=True)
        island, store = SERVER + "src/island.rs", SERVER + "src/store.rs"
        whole, left = f"dead-module {island} island", f"unreachable-fn {island} guest_only"
        other, new = f"unreachable-fn {store} idle", "is a new line; connect the code instead"
        config = json.loads(FILES[callers.CONFIG])
        self.write(callers.CONFIG, json.dumps(dict(config, v3_files=config["v3_files"] + [island])))
        self.plant(SERVER + "src/lib.rs", "pub mod store;", "pub mod store;\npub mod island;")
        self.write(island, "pub fn feature() {}\npub fn guest_only() {}\n")
        self.allow(whole)
        git("init", "-q")
        git("add", ".")
        git("commit", "-qm", "base")
        self.assertEqual(self.check("--base", "HEAD")[0], 0)
        # One function is connected now, so the file as a whole is no longer dead.
        self.plant(SERVER + "src/api.rs", "{ helper() }", "{ helper(); crate::island::feature() }")
        self.allow(left)
        self.assertEqual(self.check("--base", "HEAD")[0], 0, self.check("--base", "HEAD")[1])
        with self.subTest("the line of the file is kept beside the new one"):
            self.allow(whole, left)
            self.assertIn(f"`{left}` {new}", self.check("--base", "HEAD")[1])
        with self.subTest("a function that the file does not have"):
            gone = f"unreachable-fn {island} imagined"
            self.allow(left, gone)
            self.assertIn(f"`{gone}` {new}", self.check("--base", "HEAD")[1])
        with self.subTest("a function that the file did not have on the base"):
            added = f"unreachable-fn {island} added"
            self.write(island, "pub fn feature() {}\npub fn guest_only() {}\npub fn added() {}\n")
            self.allow(left, added)
            code, out = self.check("--base", "HEAD")
            self.assertEqual(code, 1)
            self.assertIn(f"`{added}` {new}", out)
            self.assertNotIn(f"`{left}` {new}", out)
            self.write(island, "pub fn feature() {}\npub fn guest_only() {}\n")
        for malformed in ("unreachable-fn", f"unreachable-fn {island}", ""):
            with self.subTest("a malformed line", line=malformed):
                self.allow(left, malformed)
                code, out = self.check("--base", "HEAD")
                self.assertEqual(code, 1)
                self.assertIn(f"`{malformed}` {new}", out)
        with self.subTest("another rule for the same file"):
            quiet = f"allow-dead-code {island} guest_only"
            self.write(island, "pub fn feature() {}\n#[allow(dead_code)]\npub fn guest_only() {}\n")
            self.allow(left, quiet)
            self.assertIn(f"`{quiet}` {new}", self.check("--base", "HEAD")[1])
            self.write(island, "pub fn feature() {}\npub fn guest_only() {}\n")
        with self.subTest("a function of another file"):
            self.write(store, FILES[store] + "pub fn idle() {}\n")
            self.allow(left, other)
            code, out = self.check("--base", "HEAD")
            self.assertEqual(code, 1)
            self.assertIn(f"`{other}` {new}", out)
            self.assertNotIn(f"`{left}` {new}", out)
            self.write(store, FILES[store])
        with self.subTest("the base has no line for the file"):
            git("commit", "-qam", "exchanged without its line")
            self.allow()
            git("commit", "-qam", "nothing listed")
            self.allow(left)
            self.assertIn(f"`{left}` {new}", self.check("--base", "HEAD")[1])


if __name__ == "__main__":
    unittest.main()
