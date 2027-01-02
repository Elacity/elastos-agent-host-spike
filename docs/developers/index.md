# Make an app for ElastOS

ElastOS gives a person a Home: their own place for files, people, money and AI, on their own computer. You can write apps for it. A person installs your app in their Home, and it works with their things only as far as they allow it.

An app is one small program. It has no files, no connections and no clock of its own. It asks Home for what it needs, and Home shows its screen. So a person can try the app of somebody they do not know, and you never have to run a server.

**Start here:** [Build and preview your first app](start.md). You need the installed `elastos`, Rust, and no copy of the ElastOS source.

## The way through these pages

- [How an app works](app.md): the screen, the events, and what the app remembers.
- [Files and saved data](files.md): the app's own folder, and files that a person hands over.
- [Test an app](test.md): on your computer, in the preview, and in a script.
- [Asking for permissions](permissions.md): the rules, and how to ask well.
- [Publish an app](publish.md), [bring out an update](updates.md), [withdraw an app](withdraw.md) and [sell an app](paid.md).
- [Refusals and what to do](refusals.md): look up the words that a command or your app got.

## What you can count on

The walkthrough checks the marked commands and their output with the installed program. It skips the public install command. The [interface pages](interfaces.md) show the interface files. The [refusal guide](refusals.md) lists messages from the source files that the guide checks. To see which version you have, run `elastos --version`.

## Scope of these pages

- Home installs apps and services from other people. You can make a service too, but these pages have no chapter about it yet. Home checks automatically at startup and every hour for withdrawals and new versions, stops withdrawn ones, and reports new versions in Inbox for the owner to update.
- There is a larger screen, `elastos:ui@0.3`, with lists, tables, more windows and Home's own services such as contacts. It stands in `docs/UI_V03.md` of the ElastOS source and has no chapter here yet. The preview does not draw it.
- The app library can read and write files, send and receive messages, and wait on the app's clock. The [interface table](interfaces.md#with-the-library-or-without-it) names the functions.
- A screen holds text, controls and small pictures. There is no moving picture and no sound.
