# The Desktop

Status: this document describes **today**.

Home has one Desktop. `home-desk` is a sealed view that decides, and a part of Home's own page draws what it says, without
a frame and without a page of its own. Older versions had a desktop in a page of `home-gui`, and this one was the New
Desktop beside it. Who chose the Desktop by an older name (`home`, `home-gui`), or a view that no Home has any more, has
this one, and the choice gets the new name once the desktop has started. When it does not start, also because its view is
missing, Home's page says so and offers to try again, This Home, and Terminal where there is one. This document is the
contract between the parts of the Desktop.

| Part | Where | What it does | What it can do |
| --- | --- | --- | --- |
| Home's page | `capsules/home/browser/home-desk-host.js`, `home-desk-relay.js` | Passkey and session. Starts the view, passes its messages and those of the drawing on, starts apps. | Everything Home may. |
| The drawing, "the page" below | `capsules/home/browser/home-desk-stage.js`, `capsules/home/browser/gui/desk/` | Draws the scene, takes mouse, finger and keys, holds the windows of the apps. | It is a part of Home's page. Home takes from it what it takes from the Desktop, with a name that Home gave it, and no launch: the Desktop has no address. |
| The view | `capsules/home-desk` | Decides on windows, Dock, search, menus, spaces and the settings of the desktop. | Nothing. It has no asks, no address, no token. |

The view runs in its own worker, like every Bus v2 app. A mistake in it can show a wrong desktop, and nothing else.

## The closed interface

The view and the page tell each other values of one closed set of types: the crate `elastos-home-desk`. The view, the
Runtime and the gateway all check with the same code. A field that is not in the types, a text over its limit or a name
with a control character is refused as a whole.

- **`Turn`**, from the page to the view: a number, the name of the page, and what happened (`Told`): the size of the
  screen, facts of this Home, what was kept, what a person did (`Did`), what became of an app (`ContentNow`), the menus
  of an app, and whether a wish was done.
- **`Scene`**, from the view to the page: everything that is on the screen now, whole after every turn. There is no
  difference to apply, so a page that missed one scene is right again with the next.

A scene names what is on it and never says how to do something:

- An app is a name from the facts. A file is the name of a thing on the desktop. A picture is a name of a small fixed
  list. There is no markup, no style, no address and no script in a scene.
- The view writes English and puts each name, search and text of somebody's own choosing between the marks U+2068 and
  U+2069. The page says everything else in the language of the person ([docs/WORDS.md](WORDS.md)) and takes the marks away.
- What an app starts with is a **start value**: a number or a name that the page made up. The page alone knows the value
  behind it. A view cannot make one up: an unknown one starts nothing. Two are plain words: the pages of System, and what
  a person wrote in Search, for Library, Chat and the Assistant to look further.
- What only the page can do is a **wish** (`Want`): end or start an app, write down the layout, change the look, look for
  files, lock.
  Each has a number and is done once. The page does what is for a person (locking, leaving, the Home keys, the whole
  screen, a changed look, an app's own menu command, a file of the desktop) only when the turn that led to the wish had
  a press or a key of the person a moment ago.

Limits: 512 KiB for a turn and for a scene, 64 windows, 1,000 icons, 2,000 cells, 8 pages. `check.rs` has all of them.
A desktop with more than that shows less and never nothing: the page tells its facts in several turns and leaves out second
lines, the view shortens its scene in the same order, and a name over its limit is left out alone.

## The way of a message

1. The page sends `home:desk-turn` to Home's page. It sends the next turn after the answer to the last one, and puts
   what happens in between into that next turn.
2. Home's page adds the name that it gave this page and posts the turn to `/api/apps/home/desk?app=<view>` with the Home
   session. The gateway checks the session and the turn, and passes it to the Runtime as this person.
3. The Runtime checks it again and hands it to the view as a message. Only an app whose manifest names
   `elastos:home-view@0.1` gets one, and only a `shell` may name it.
4. The view answers with `elastos:home-view/desk.show(scene)`. The Runtime checks the scene and keeps the newest one of
   each page. A scene outside the rules is refused with its reason, and the last good one stays.
5. Home's page waits at `GET /api/apps/home/desk?app=&page=&after=` and passes the scene on as `home:desk-scene`. The
   answer is 200 with the scene and its number, 204 when there is no other one yet, and 404 when this person has no such
   view. A view shows one scene for each turn, so a desktop at rest is only asked every ten seconds whether it still runs.

Every tab has a page name of its own and its own desktop. One view serves up to eight of them. The oldest makes room,
and its page starts over when it is used again: a view that does not know a page answers `lost`, and the page then tells
everything once more. The apps in its windows go on. What Home or an app asked to open meanwhile, or before the page knew
who is here, goes along behind that until a scene shows that it was heard (`turns.begin`, `turns.heard`). While Home
starts a view that ended, it answers a turn with `begins`: the page then keeps what was asked for, however long the start
takes, and tells the person when something they did was not taken.

## Apps in the windows

The page has one element for each window that a scene names, and starts its app once. The element is never moved in the
page, because the page of an app would start again. It ends the app when the scene no longer names the window.

- **An app with the larger screen** ([docs/UI_V03.md](UI_V03.md)) is drawn by Home's page in the window itself, in a tree
  of its own and without a frame. It can open a window more of the same run, name its windows and count on its icon. The
  view gets the name and the number, never the launch.
- **An app that is a web page of an earlier kind** does not open. Home's page holds no frame, and the window says so.
- **An app with a browser tab of its own** has no window at all. The view asks for the tab (`tab`), and Home's page opens
  it ([HOME_SHELL_HOST_CONTRACT.md](HOME_SHELL_HOST_CONTRACT.md#apps-in-a-browser-tab-of-their-own)). No tab opens by
  itself, so the desktop forgets such an app when it starts again.
- **A sealed app with the small screen** has no page. Home's page reads its screen and passes it on (`home:frame-call`), and the page draws it
  with Home's own code (`home-frame.js`). It can ask only for the apps that were started for its own windows.
  The Runtime calls a running app by a number. Home's page knows which app it is, so its buttons, its invite and Home's
  window for choosing a file work as in Home's own panel, and Home asks for it when it waits for a permission.

`window_policy` in the manifest says what a second opening does. `single` and `hybrid` bring the window that is there, and
`multiple` opens one more. An app that says nothing is treated as `hybrid`: "New Window" in its menu still gives another.

## The view answers a moment later

The view is another program: its scene comes 10 to 60 milliseconds after a press. So that nobody notices,

- what a person writes right after asking for Search, the apps or a new name is kept and put into the field when it is
  there (`desk/input.js`);
- a scene that does not know of the person's last act moves no keyboard (`turns.newest`), and an app that ends late takes
  it from nobody who is somewhere else by now;
- a press on the Dock, Wallet or Inbox says whether what it brings was behind when the person pressed (`With::behind`). It
  may be in front by itself when the press arrives, and the press never puts that away;
- settings go to Home one after the other.

## Search

The view knows the windows, the apps, and the people and settings that the page told it as facts (`PlaceFact`), each with
a start value. Files are Home's own list: the view wishes for them (`Want::Find`), the page asks `/api/apps/home/search`
and tells the answer with the words it was for (`Told::Found`). An answer for other words is dropped. A look that failed
says so, and is not "nothing found".

## The first day, notices and questions

- A person's first desktop asks what they would like to do first (`first.rs`). The question stays until the person puts
  it away with any answer or Escape, also over a new start of the desktop, and does not come again then (`firstWishDue`
  in the file). What Home, a link or another app opens goes before it and is no answer: it is back when that is gone.
- A missing Recovery Kit is a reminder in the bar, once for each time the desktop opens.
- A notice names a request in Home's own words, or the friend who wrote, never what an app wrote. A contact request brings
  Inbox's own answer along: the page puts it into the notice (`desk/questions.js`). So do the questions of Browser and of
  Community in their windows. When Inbox is a sealed app, all of them open Inbox at the request.
- An app that ended says so in the window where it was: once, with the cause when Home knows it, and with "Open again".
  What the person wrote there and did not send is in the next run. An app that did not open says that, and "Try again".
- An app in Home's own panel lies over the whole desktop. Home says so (`covered`), and the desktop says when the person
  brings something else forward.

### How a window is held

A window is held by a few calls, the same for each kind (`capsules/_shared/drawing-mount.js`):
`mount`, `update`, `setVisible`, `setActive`, `resize`, `focus`, `close` and `dispose`.

- **The larger screen:** `mountScreen` in `capsules/home/browser/gui/screen/mount.js`. The page of a further browser tab uses it too.
- **The small screen:** `mountSmallScreen` in `capsules/home/browser/drawing/small.js`.
- **A tree of its own for each window.** Home's page finds no element of an app, and a press on one is a press on the
  window. Whoever listens on the page asks `event.composedPath()` what was pressed. No style goes in or out.
- **The place gives the size.** The holder has a width and a height, and everything in the window is a part of them. Only
  a window that reaches an edge of the display sets `--s-safe-top` and `--s-safe-bottom` on its holder.
- **One window works at a time.** The desktop says which one with `setActive`. No other one takes the keyboard, and a
  question of Home takes no yes there.
- **A window closes with what was written in it.** `close` answers `false` while something did not reach the app. The
  window says so, and closes when the person asks once more. `dispose` ends every read, timer, sound and picture.
- **What an app asks of Home** goes through `createRequests` in `capsules/home/browser/drawing/requests.js`: one thing
  over all windows at a time, and one answer, for the window that asked.
- **A browser has about six lines to Home.** All windows share one question for news (`screen/news.js`,
  `POST /api/apps/home/screen-news`), and three pictures move at a time (`screen/moving.js`), the one in front always.

## In Home's own page

The desktop stands in Home's page, in `#home-desktop`.

- **The rest of Home speaks to it as to a frame.** `home-desk-stage.js` has a window that takes messages, an address, and
  a page that has loaded. Messages are copies and arrive a moment later, as between windows. It opens this desktop and
  nothing else: with any other address Home says that the view did not start.
- **What a frame kept apart is kept apart by `desk/here.js`.** Each rule of the desktop's styles counts for the desktop
  alone, also the ones that speak of the whole page. The desktop hears keys and presses on itself, and those on nothing
  while Home asks nothing. All that it listens to, its timers and its marks on the page end with it.
- **An app that Home draws has no frame either.** `desk/screen-here.js` holds it as a frame would be held, so Home and the
  desktop check what comes from it as before. Its keys and presses are its own. The keys of Home that it does not use go on
  to the desktop, as from any app (`screen/window.js`).
- **Home's server takes the launch of an app from Home's page for the parts of its screen** (`/api/apps/<app>/screen/...`
  and the picture of Browser), and for nothing else.
- **This Home** is the window for passkeys, the Recovery Kit and updates. **System** is the app.
  The desktop uses the name from Home in the title bar, window lists, Search and close announcement.
  On a phone the title appears between Close and Minimize. Home draws the page without a frame
  (`capsules/home/browser/settings/frame.js`). It runs with a `document` and a `window` that are only its part of the page
  (`here.js`) and speaks to Home with the messages of an app. What it draws is made from `settings/index.html`
  (`node scripts/system-page.mjs build`). Where no desktop opens, the same page stands over the screen that says so
  (`home-settings.js`), also for its former address `/apps/system/`. Home's server takes the launch of System from Home's
  page, and that of no other app.
- **No web page stands in a window.** The rules of Home's page allow no frame (`frame-src 'none'`), and Home refuses to
  open such an app with a sentence. The five apps with a page have a browser tab of their own.
- **One window works at a time.** A question of an app in another window does not come forward while a person writes; the
  desktop says who asks.

## What is kept

The Desktop reads and writes the same file as the one of older versions (`browser-state.json`: `layout`, `session`,
`recent_targets`), in the same words. Who comes from there finds the same icons, the same Dock and the same windows.
Fields that this version does not know stay as they are.

Home keeps a list of windows for each browser. The page takes the one of its own, wherever Home has put it, and a browser
that cannot be told from others gets a desktop that is not written down. Each save names the browser and the order of its
changes (`desk/saves.js`), one save travels at a time, and what Home did not take while it was silent is sent again.

The place of an icon is the person's on every screen. A smaller screen draws an icon inside and writes nothing down.

A window that was put away is there again the next time, still put away: Overview, the Dock and search have it. Its app
does not run until the person brings it back. The view names it to the page only then, and until then calls it in the
kept session by its start value, so the page can write it down again.

## When something ends

- **The view ends by itself.** Home notices it with the next turn, or within half a minute. It starts the view once
  more, and the page tells it what stands where. If it ends again within a minute, Home says so and offers to try again.
- **The view cannot be started.** Home says so and offers to try again, This Home, and Terminal. The choice stays.
- **Lock, sign-out, another person.** Home's page drops the view's scenes and the page together with the session.

## Tests

- `cargo test -p elastos-home-desk`: the types and their limits.
- `cargo test` in `capsules/home-desk`: what the view decides, with a long random walk through all that can be told.
- `node --test scripts/home-desk-page.test.mjs`: the page and Home's relay without a browser.
- `node scripts/home-desk-browser-smoke.mjs`: page, relay and view together in a real browser, on a desk and a phone.
- `node scripts/home-desk-journeys-smoke.mjs`: what a person must not lose, one journey after the other, on the same stage.
  Both with `DESK_ENGINE=webkit` for Safari's engine.
- `node scripts/home-desk-places-smoke.mjs`: Home's page is the same with the desktop, without it and after it.
- `node scripts/app-screen-desk-smoke.mjs`: apps that Home draws, in Home's real page.
