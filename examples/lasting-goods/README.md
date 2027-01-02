# A calendar whose maker is gone

> **Earlier interfaces.** `postcard.rs` uses the earlier messaging interface.
> `every-door.rs` exercises the earlier core and screen interfaces. The current
> `elastos capsule build` refuses manifests that pin the earlier packages.
> See [Bus v2](../../docs/BUS_V2.md#messages) and [Postcard](../developers/postcard/lib.rs).

A first version for review. It is off until the owner of a Home turns it on.

The app is a calendar for every month from 1583 to 9999. Its maker built and
signed it with ElastOS 3.0.0 and then threw the key away. So nobody can repair
it, bring a new version or answer a question about it. It has to work without
them, and this shows that it does.

## Show it in five steps

You need this folder and a running Home of this version. You may take the
computer off line before you begin.

1. Turn it on.

   ```
   elastos config set lasting_goods true
   ```

2. Check the app. Nothing is installed, and nobody is asked.

   ```
   elastos lasting check elastos/goods/3.0/perpetual-calendar
   ```

   It says that the files are whole, that the maker's signature holds, and that
   the app needs nobody else. Change one letter in a copy of the folder and try
   that: it says "Do not open it".

3. Open it.

   ```
   elastos lasting open elastos/goods/3.0/perpetual-calendar
   ```

   The first time Home asks whether you approve this maker's key. Compare it
   with the one that the command shows, approve it, and give the command again.
   Then Home asks once more, for the app itself. Open "perpetual-calendar" in
   Home and turn a page.

4. Look at the app in Marketplace. Under "Its maker" stands what Home knows.
   `elastos lasting list` says the same for every installed app.

5. Keep it, for yourself or for somebody else.

   ```
   elastos lasting keep perpetual-calendar --into ~/Documents
   ```

   The new folder holds the app as its maker signed it, and `READ-ME.txt` says
   how to open it and how to check it without ElastOS. Take it to another Home
   and begin at step 1.

What you saved with an app is not in such a folder. It stays in your Home.

## Show that a later version keeps its word

```
cargo test -p elastos-lasting        # in elastos/: six apps of 3.0.0, compared byte for byte
python3 scripts/lasting-check.py     # the same rule for developers, without a compile
```

Then add one line to `elastos/wit/packages/ui-0.2/package.wit` and run the
second command again. It names the apps that would stop and says where the line
belongs. `--beside elastos:ui@0.2` moves it there.

## What is in this folder

| File | What it is |
| --- | --- |
| `perpetual-calendar.rs`, `every-door.rs` | Sources for two of the six frozen apps |
| `postcard.rs`, `Cargo.toml` | A later version of Postcard with pages of cards. The frozen Postcard and its tape still use a list for sent mail. |
| `stories/` | What a person and Home did when the tapes were made |
| `journey.py` | The five steps on two installed Homes, for a test |

The other three apps are the app that `elastos capsule init --with-part` writes,
[app-files](../app-files/lib.rs) and [Documents](../../capsules/documents).
The six frozen apps stay in `elastos/goods/3.0/`. They are never built again.

Run `cargo test --locked --manifest-path examples/lasting-goods/Cargo.toml`
from the repository root to test the later Postcard. CI builds its component
separately. The replay check always uses the original signed app and its tape.

On Linux `journey.py --bin DIR --off-line` does it without any way out of the
computer.
