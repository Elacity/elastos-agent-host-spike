# Homes of ElastOS 2.1.0-rc.4

`homes-of-2.1.0-rc.4.tar.gz` holds small Homes that the code of 2.1.0-rc.4 (commit
`b73bc648f1`) wrote itself. Nothing in them was written by hand. The tests open them with
`HomeOf21` in `src/home_of_2_1.rs`. All keys in them were made for a test; nobody uses them.
The published release is 22 commits later (`bfeefa0ff5`). It also gives a new owner the default
wallet at sign-up: one key, with an account on two chains.

| Home | What it has |
| --- | --- |
| `paying` | A payment that waits for an answer in the person's own wallet, the item it is for, and the use counts and revocations of app rights |
| `bought` | An item bought in Marketplace, opened in Library, with its finished payment |
| `creator` | A published item: its mint, its key for the Recovery Kit, the terms saved before, and the wait for its last block |
| `kit` | `the-kit.json`, a Recovery Kit with Creator's keys, and the Home that saved it |
| `pool` | A pool of three Homes |
| `share-owner`, `share-member` | A mint with two of three members: both keep a share, and the third one's share waits at both |
| `dismissed` | A request to a Home that was dismissed in Custody |
| `directory-no` | A No to the public list of channels, after an earlier Yes |

To write them again: apply `homes-of-2.1.0-rc.4.patch` to the source of `b73bc648f1`, build its
programs for custody, protection and decryption, name them in `ELASTOS_TEST_CUSTODY_PROVIDER_BIN`,
`ELASTOS_TEST_PROTECT_PROVIDER_BIN` and `ELASTOS_TEST_DECRYPT_PROVIDER_BIN`, name an empty folder
in `RC4_HOMES`, and run the tests that the patch changes. Spent one-time tokens and the stand-in
apps of the tests are left out of the archive. Then set `WRITTEN_AT` in
`src/home_of_2_1_fixture.rs` to a time in the same hour: the pools of these Homes end.

`release-2.1.0-rc.4.json.gz` is the public `release.json` of that version, as its publisher signed it.
