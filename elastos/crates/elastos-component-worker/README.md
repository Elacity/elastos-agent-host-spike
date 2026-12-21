# elastos-component-worker

Home's confined component worker. A release build uses the same v1 fuel
ceiling as a local activation.

## Test-only feature

`stop-target-fuel` raises that v1 ceiling to the budget
`prepare_stop_target_for_test` sets on a local entry. A stop test uses
it so a spinning guest can outlast the stop. It is not part of a release
build.

Installed tests keep the release-shaped worker. Only the tests that stop
a spinning v1 guest build a separate worker with this feature.
