# Home for everybody

Home and its apps can be used with a keyboard alone, with a screen reader, with
words at 200 %, with high contrast, with less motion, and with a finger. This
page says what holds everywhere, what a page or an app has to add, and which
tests measure it.

## The keys of Home

| Keys | What they do |
| --- | --- |
| `F6`, `Shift`+`F6` | from part to part: the bar, an open panel, the app in front, the Dock, the icons |
| `Tab`, `Shift`+`Tab` | from place to place inside a part |
| arrow keys | through a list, a menu, tabs, choices, the bar and the Dock |
| a letter | to the next entry of a list or menu that begins with it |
| `Enter`, `Space` | press |
| `Shift`+`F10`, menu key | the menu of the chosen place |
| `Escape` | closes what opened last and gives the keyboard back |
| `Ctrl` or `⌘` + `Space` | Search |
| `F3` | Overview, then `Tab` and the arrow keys; `Delete` closes a window or a Desktop |
| `Alt`+`Tab` | from window to window |
| `Ctrl` or `⌘` + `/` | all keys on one page |

What a mouse does by dragging also stands in a menu in words: a window moves,
changes its size and goes to another Desktop through **Window** in the bar; an
icon on the desktop, an app in the Dock and an app on the phone's Home screen
move through **Move** in their own menu. While something moves, a line on the
screen says so and is read out. `Enter` keeps it, `Escape` puts it back.

An app sits in a frame, so Home does not see its keys. The app's page passes on
the name of a key of Home that it did not use itself (`elastos:home-key`). An
app that uses such a key says so with `preventDefault`; the key then does that
one thing only.
Home takes it only from the app that has the keyboard, only while a person has
just pressed something, and only a name from its own list. Nothing else that a
person types leaves the app.

## What every page gets by loading two files

`elastos-ui.css` (the look):

- the mark of the keyboard on every place, 3 : 1 against its ground with every
  accent. A dark part in a light page sets `--el-focus` for itself. A bare field
  sets `--el-focus-ring: 0 none`, and the frame around it carries the mark;
- `--el-accent-words` for words in the accent colour and `--el-accent-fill` for
  the ground of words on it. The plain `--el-accent` is too pale for both;
- more contrast, the system's own few colours, and less motion, when a person's
  system asks for them. A picture that is cut out of its ground (a mask) has to
  give itself a system colour. With less motion a transition has no length and
  no end is told, so code that waits for the end asks for the setting first;
- 24 px for a mouse and 44 px for a finger. A smaller sign keeps its size and
  gets a larger reach with `::after`. These rules ask for the body of a page.
  What Home draws in a tree of its own has none, so its own sheet repeats them:
  `settings/style.css` for This Home, `gui/screen/screen.css` for the apps.

`elastos-keyboard.js` (the behaviour; the top of the file lists its rules):

- a list that is drawn anew keeps the keyboard on the same entry;
- a button that is switched off while it works has the keyboard again
  afterwards, and what closes gives it back to what opened it;
- after a press only the very same place gets the keyboard back, and a second
  press of a hurried hand is ignored there. So a second `Enter` never presses a
  button that was not there before;
- a list is one stop for `Tab`, a question with `aria-modal="true"` keeps `Tab`
  inside;
- `window.elastosKeyboard.next(key, from, nodes)` gives the neighbour in a row, a
  column or a grid, for a page that has a grid of its own; `elastosKeyboard.go(node)`
  leads the keyboard to a place and shows its mark, also where the web browser
  still thinks of the mouse because the key was pressed in another frame.

`scripts/vendor-ui-tokens.sh` copies both into every app. A sealed app has
nothing to do: Home draws its screen on a page that has them.

## What a page has to add

- A name for everything that can be pressed: its words, or `aria-label`. Ten
  buttons that all say "Open" need the name of the thing as well.
- `aria-current`, `aria-selected`, `aria-pressed` or `aria-checked` on what is
  chosen or on. The look for contrast follows these and no class.
- `role="status"` on the line that says what happened.
- When the page becomes another one, the keyboard goes to its heading
  (`tabindex="-1"`). A question opens on the answer that changes nothing.
- A drawer or a panel that is away is `hidden`, `inert` or `visibility: hidden`,
  not only moved off the screen.

## How it is measured

| Test | What it does |
| --- | --- |
| `scripts/app-keyboard-walk.test.mjs` | walks every app with real keys, there and back, in seven looks and sizes; then one errand in each app |
| `scripts/home-keyboard.test.mjs` | the desktop with its windows, Overview, the launcher, icons, Dock and phone |
| `scripts/app-lists-keyboard.test.mjs` | each rule of `elastos-keyboard.js` |
| `scripts/system-app-desk-smoke.mjs` | among others: 24 and 44 px in This Home as Home draws it, on a phone upright and sideways and on a tablet |
| `scripts/home-for-everybody.test.mjs` | words at 200 % and a page 320 px wide; 4.5 : 1, and 7 : 1 with more contrast; the system's colours; 24 and 44 px; motion; names, parts and language |

The walk reports a place that has no name, cannot be seen, shows no mark, or
that only a mouse can reach, and a page that loses or keeps the keyboard. A new
app joins all of them with one entry in `scripts/lib/app-walk-pages.mjs`: what
the computer answers, and what stands on the page once it is ready.

## Limits

- Browser shows websites as a picture. A screen reader cannot read them, and
  Browser says so. `F6` leads out of a website.
- For a mouse the three window buttons stay 12 px. **File** and **Window** in
  the bar do the same in words. On touch each takes 44 px.
- A phone shows one window at a time and has no **Window** menu. A key that leads
  into its Dock brings the Dock up over the app. When the Assistant closes there,
  the app has the keyboard, not the Dock.
- While a game runs in Games, `F1` to `F3` save it and `F5` to `F7` load it, as
  before. So `F3` is not Overview there, and `F6` does not lead out:
  `Shift`+`F6` does.
- The tests use Chromium. Safari, Firefox, real phones and real screen readers
  have to be tried by a person.
