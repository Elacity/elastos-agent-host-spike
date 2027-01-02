# Limits

Home holds every app to the same numbers, so one app cannot take the computer away from the others. The library checks the ones for a screen before Home sees it.

## A screen

| What | At most |
| --- | --- |
| Blocks | 32 |
| Controls | 8 |
| Pieces of text | 64 |
| Lines of lists, and tabs | 32 |
| One text, also what a person sends | 1,000 bytes |
| All text together | 16 KiB |
| The name of an action | 64 signs |
| Table | 8 columns, 32 rows |
| Options of a choice | 16 |
| Blocks inside blocks | 2 levels |
| Picture | one, 12 KiB, 2,048 by 2,048 points |

<!-- limit: MAX_BLOCKS = 32 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_BUTTONS = 8 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_SPANS = 64 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_ITEMS = 32 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_TEXT_BYTES = 1000 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_DOCUMENT_BYTES = 16 * 1024 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_ACTION_BYTES = 64 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_COLUMNS = 8 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_ROWS = 32 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_OPTIONS = 16 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_DEPTH = 2 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_PICTURE_BYTES = 12 * 1024 | elastos-frame-rules/src/lib.rs -->
<!-- limit: MAX_PICTURE_SIDE = 2048 | elastos-frame-rules/src/picture.rs -->

## A running app

| What | At most |
| --- | --- |
| Memory | 128 MiB |
| Apps that run at the same time in one Home | 16 |
| `params` or body of one call | 1 MiB |
| One read | 16 MiB |
| Answer to a call | after 2 seconds the call ends with `timeout` |
| One wait for the answer of a person | 30 seconds, and the question stays |
| Questions of one app that wait for an answer | 32 |
| Random bytes in one call | 64 KiB |
| Computing time | it fills up while the app waits; an app that computes for long without a pause ends |

<!-- limit: COMPONENT_MEMORY_SIZE = 128 * 1024 * 1024 | elastos-compute/src/providers/component.rs -->
<!-- limit: V2_RESIDENT_CAP_PRODUCTION = 16 | elastos-compute/src/providers/component.rs -->
<!-- limit: V2_INVOKE_BODY_MAX = 1_048_576 | elastos-compute/src/providers/component.rs -->
<!-- limit: HOST_MAX_READ_BYTES = 16 * 1024 * 1024 | elastos-compute/src/providers/bus2_stream.rs -->
<!-- limit: V2_HOST_DEADLINE = Duration::from_secs(2) | elastos-compute/src/providers/component.rs -->
<!-- limit: WAIT_FOR_A_PERSON = Duration::from_secs(30) | elastos-server/src/resource_bridge/capability_wait.rs -->
<!-- limit: MAX_PENDING_PER_SESSION = 32 | elastos-runtime/src/capability/pending.rs -->
<!-- limit: V2_RANDOM_MAX_BYTES = 64 * 1024 | elastos-compute/src/providers/component.rs -->

## The app as a file

| What | At most |
| --- | --- |
| All files in the finished app at build time | 2 MiB |
| The program Home loads | 8 MiB |
| All files in a bundle that Home reads | 64 MiB |
| One part, all parts, their number | 2 MiB, 8 MiB, 32 |

The builder adds the sizes of `capsule.json`, the program, all parts and all icons. If the total exceeds the build limit, [the error message](refusals.md#the-app-is-too-large) lists the largest files.

<!-- limit: COMPONENT_MAX_BYTES = 8 * 1024 * 1024 | elastos-compute/src/providers/component.rs -->
<!-- limit: MAX_BYTES = 64 * 1024 * 1024 | elastos-server/src/build_cmd/modules.rs -->
<!-- limit: MAX_CAPSULE_MANIFEST_BYTES = 64 * 1024 * 1024 | elastos-common/src/capsule_manifest_file.rs -->
<!-- limit: MAX_DEPENDENCY_BYTES = 2 * 1024 * 1024 | elastos-module-record/src/lib.rs -->
<!-- limit: MAX_DEPENDENCIES_BYTES = 8 * 1024 * 1024 | elastos-module-record/src/lib.rs -->
<!-- limit: MAX_DEPENDENCIES = 32 | elastos-module-record/src/lib.rs -->

## Messages

| What | At most |
| --- | --- |
| The text | 32 KiB |
| Attachments | 16, each named in 512 bytes |
| Answer to a sent message | 10 seconds, then the app hears later |
| Wait for the next one | 30 seconds, then ask again |
| Messages in one minute | 60 from one app, 120 from all apps of a person |

<!-- limit: SENDS_PER_MINUTE = 60 | elastos-server/src/api/home_door.rs -->
<!-- limit: PERSONS_SENDS_PER_MINUTE = 120 | elastos-server/src/api/home_door.rs -->

<!-- limit: V2_MESSAGING_BODY_MAX = 32 * 1024 | elastos-compute/src/providers/component.rs -->
<!-- limit: V2_MESSAGING_ATTACHMENTS_MAX = 16 | elastos-compute/src/providers/component.rs -->
<!-- limit: V2_MESSAGING_ATTACHMENT_BYTES_MAX = 512 | elastos-compute/src/providers/component.rs -->
<!-- limit: V2_MESSAGING_SEND_DEADLINE = Duration::from_secs(10) | elastos-compute/src/providers/component.rs -->
<!-- limit: V2_MESSAGING_NEXT_EVENT_DEADLINE = Duration::from_secs(30) | elastos-compute/src/providers/component.rs -->

## A publisher

| What | At most |
| --- | --- |
| Apps in your list | 48 |
| Withdrawals in your list | 64 |
| The signed list | 64 KiB |
| Apps from other people in one Home | 128 |

<!-- limit: MAX_CATALOG_ENTRIES = 48 | elastos-server/src/app_catalog.rs -->
<!-- limit: MAX_REVOCATIONS = 64 | elastos-server/src/app_catalog.rs -->
<!-- limit: MAX_ENVELOPE_BYTES = 64 * 1024 | elastos-server/src/signature_envelope.rs -->
<!-- limit: MAX_INSTALLED_APPS = 128 | elastos-server/src/app_install.rs -->
