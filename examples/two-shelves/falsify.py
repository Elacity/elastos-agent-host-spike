#!/usr/bin/env python3
"""Break the example on purpose, one rule at a time, and see the test that is there for it turn red.

  python3 examples/two-shelves/falsify.py

Works on a copy of this folder and changes nothing here. It builds in that copy too: a program that an earlier run made with
a fault in it must never be taken for this one. It exits 1 when a fault gets past the test that is named for it,
or when a line that it wants to break is no longer there.
"""
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]

# The crate, the file, the line, what it becomes, and the test that has to notice.
FAULTS = [
    ("app", "src/app.rs", ".filter(|_| self.on())", ".filter(|_| true)",
     "while_the_switch_is_off_nothing_leaves_and_nothing_runs"),
    ("app", "src/app.rs", "        self.on()\n            .then_some(())", "        true.then_some(())",
     "while_the_switch_is_off_nothing_leaves_and_nothing_runs"),
    ("app", "src/app.rs", "        if !self.on() {\n            self.left_alone", "        if false {\n            self.left_alone",
     "while_the_switch_is_off_nothing_leaves_and_nothing_runs"),
    ("app", "src/app.rs", "let wanted = self.on() && self.kept.helper;", "let wanted = self.kept.helper;",
     "a_helper_gets_a_page_only_when_its_person_says_so_and_loses_it_again"),
    ("app", "src/app.rs", "&& self.waiting && self.left_alone.is_none()", "&& self.waiting",
     "a_message_of_another_app_is_left_with_home"),
    ("app", "src/app.rs", "if known.is_some() && !theirs {", "if false && !theirs {",
     "the_shelf_of_somebody_else_does_not_replace_the_friends"),
    ("app", "src/app.rs", "Shelf::read(&file.bytes).map_err(|why| not_ours(SHELF, why))?", "Shelf::read(&file.bytes).unwrap_or_default()",
     "a_file_that_is_no_shelf_is_never_written_over"),
    ("app", "src/app.rs", "vec![seen.into(), told(&book.about), what_about(&book.about)]",
     "vec![told(&book.about), what_about(&book.about), seen.into()]", "a_phone_shows_what_a_friend_can_see_and_every_column"),
    ("app", "src/app.rs", "position(|sent| sent.id == id) else {\n                    return;",
     "position(|sent| sent.id == id) else {\n                    self.note = \"It arrived.\".into();\n                    return;",
     "news_that_nobody_waits_for_does_not_push_away_an_answer"),
    ("app", "src/app.rs", "                let takes_back = true;\n                self.unsure.push(Unsure { id, takes_back });\n",
     "                self.forget_friend(desk).await?;\n                let takes_back = true;\n                self.unsure.push(Unsure { id, takes_back });\n",
     "who_has_my_books_is_remembered_until_the_word_to_forget_them_arrived"),
    ("app", "src/app.rs", "        if !friend.has_mine {", "        if false {",
     "a_friend_who_has_nothing_of_mine_is_not_said_to_be_asked"),
    ("app", "src/app.rs", "        let page = self.refresh(desk).await;", "        self.refresh(desk).await?;\n        let page = Ok::<(), String>(());",
     "a_friend_is_asked_to_forget_also_when_the_helpers_page_cannot_be_saved"),
    ("app", "src/app.rs", "retain(|sent| not_sent || !sent.takes_back)", "retain(|sent| !sent.takes_back)",
     "who_has_my_books_is_remembered_until_the_word_to_forget_them_arrived"),
    ("app", "src/app.rs", "match (friend.has_mine, self.arrived) {", "match (friend.has_mine, true) {",
     "that_they_have_my_books_is_said_only_when_home_said_so"),
    ("app", "src/app.rs", "\"{} Close this app and open it again to see what is there.\"", "\"{}\"",
     "a_switch_that_cannot_be_saved_says_how_to_go_on"),
    ("app", "src/shelf.rs", ".filter(|book| book.open)", ".filter(|_| true)",
     "only_open_books_are_sent_and_the_app_remembers_who_has_them"),
    ("app", "src/shelf.rs", "        self.books.push(Book { about, open: false });", "        self.books.push(Book { about, open: true });",
     "a_new_book_is_private_until_its_owner_opens_it"),
    ("app", "src/maker.rs", "        let record = record.map_err(|error| refused(&error.to_string()))?;",
     "        let Ok(record) = record else {\n            return Ok(Checked(module));\n        };",
     "a_module_that_its_maker_did_not_sign_never_runs"),
    ("app", "src/links.rs", ".filter(|place| *place < books)", "", "one_wrong_thing_refuses_the_whole_answer"),
    ("reader", "src/answer.rs", "    if !page.on {", "    if false {", "it_reads_the_page_again_for_every_question"),
    ("reader", "src/lib.rs", "                self.grant = None;\n", "", "without_the_right_it_says_so_and_forgets_what_it_knew"),
    ("reader", "src/answer.rs", "if have || seen", "if seen", "what_to_borrow_comes_from_the_links_and_is_never_a_book_i_have"),
    ("reader", "src/answer.rs", ".partition(|(_, _, book)| book.has_plain_title())", ".partition(|_| false)",
     "a_title_of_plain_words_does_not_take_the_place_of_the_question"),
    ("threads", "src/lib.rs", "left.is_some() && left == right", "left == right", "what_is_not_known_is_never_a_reason"),
    ("story", "../threads/src/lib.rs", "    #[serde(default)]\n    author: String,", "    author: String,",
     "a_book_with_only_a_title_leaves_the_links_of_the_others"),
    ("story", "../app/src/friend.rs", "Self::TakenBack => None,", "Self::TakenBack => Some(Vec::new()),",
     "two_shelves_meet_a_helper_reads_and_each_side_can_end_it"),
]


def test(copy, crate):
    """The names of the red tests, or None when the crate does not compile."""
    env = dict(os.environ, CARGO_TERM_COLOR="never", CARGO_TARGET_DIR=str(copy.parents[1] / "target"))
    done = subprocess.run(["cargo", "test", "--locked", "--no-fail-fast", "--manifest-path", str(copy / crate / "Cargo.toml")],
                          capture_output=True, text=True, env=env)
    said = done.stdout + done.stderr
    if "test result:" not in said:
        return None, said
    return set(re.findall(r"^test (?:[\w:]+::)?(\w+) \.\.\. FAILED$", said, re.M)), said


def main():
    missed = 0
    with tempfile.TemporaryDirectory(prefix="two-shelves-faults-") as folder:
        copy = Path(folder) / "examples/two-shelves"
        shutil.copytree(HERE, copy, ignore=shutil.ignore_patterns("target", "two-shelves-made", "__pycache__"))
        (Path(folder) / "elastos").symlink_to(ROOT / "elastos")
        for crate in ("threads", "app", "reader", "story"):
            red, said = test(copy, crate)
            if red is None or red:
                sys.exit(f"{crate} is red before anything is broken: {red}\n{said[-2000:]}")
        for crate, file, line, broken, name in FAULTS:
            place = copy / crate / file
            good = place.read_text()
            if good.count(line) != 1:
                sys.exit(f"{crate}/{file} has this line {good.count(line)} times, not once: {line}")
            place.write_text(good.replace(line, broken))
            red, said = test(copy, crate)
            place.write_text(good)
            if red is None:
                sys.exit(f"this fault does not compile, so it proves nothing: {broken}\n{said[-2000:]}")
            missed += name not in red
            print(f"{'red' if name in red else 'MISSED'}  {name}  <-  {crate}/{file}: {' '.join(line.split())[:70]}", flush=True)
    print(f"{len(FAULTS) - missed} of {len(FAULTS)} faults were noticed by their test")
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
