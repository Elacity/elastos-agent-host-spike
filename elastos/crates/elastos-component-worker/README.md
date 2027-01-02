# elastos-component-worker

Home's confined component worker. A release build uses the same v1 fuel
ceiling as a local activation.

## What Home can order

One process holds one program, and Home gives it one order.

- `compile`: compile an app, hand the program to Home and end.
- `run`: run that program as an app, with Home answering its calls.
- `answer`: compile a program that somebody else made and answer Home's
  questions with it until Home closes the pipe. It is the program of a WebSpace,
  or, with `part`, a part that describes itself. Each question gets a fresh
  store. A part may ask Home back for what its owner opened to it.

## Test-only feature

`stop-test-fuel` raises that v1 ceiling to the budget
`prepare_stop_target_for_test` sets on a local entry. A stop test uses
it so a spinning guest can outlast the stop. It is not part of a release
build.

Installed tests keep the release-shaped worker. Only the tests that stop
a spinning v1 guest build a separate worker with this feature.
