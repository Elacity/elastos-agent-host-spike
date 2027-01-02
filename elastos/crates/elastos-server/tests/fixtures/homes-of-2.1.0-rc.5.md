# Homes of the 2.1.0-rc.5 candidate

`homes-of-2.1.0-rc.5.tar.gz` holds small Homes that the code of the 2.1.0-rc.5 candidate
(commit `4fca48567f`) wrote itself. The tests open them with `HomeOf21::open_rc5` in
`src/home_of_2_1_fixture.rs`. All keys in them were made for a test; nobody uses them.

| Entry | What it has |
| --- | --- |
| `buyer-v3` | A film with the V3 share of this candidate, bought in Marketplace and filed in Library. Its pool is in `custody-resolved-pools.json`. The protected content setting is absent |
| `buyer-v2` | The same purchase of a film with the V2 share that 2.1.0-rc.4 writes |
| `buyer-v3-content`, `buyer-v2-content` | The shared content of each film |
| `buyer-v3-nodes`, `buyer-v2-nodes` | The three custody nodes of each film's pool, each holding its share of that pool mint |
| `share-owner`, `share-member` | A mint with a V3 share and two of three members. The third one's share waits at both in a V2 handoff |
| `direct` | A direct release operation with its share, two contributions, its receipt and one node's share store |

To write them again: apply `homes-of-2.1.0-rc.5.patch` to the source of `4fca48567f`, build its
programs for custody, protection and decryption, name them in `ELASTOS_TEST_CUSTODY_PROVIDER_BIN`,
`ELASTOS_TEST_PROTECT_PROVIDER_BIN` and `ELASTOS_TEST_DECRYPT_PROVIDER_BIN`, name an empty folder
in `RC5_HOMES`, and run the tests `rc5_homes_buyers`,
`enrolled_owner_and_one_remote_home_hold_the_missing_members_delivery` and
`local_pool_direct_release_succeeds_with_zero_custody_media_calls`. The stand-in apps of the tests
are left out of the archive.

The buyer's film comes from the candidate's own market fixture. The patch puts the share that the
candidate's `sign_pool_mint_share_with_policy` signs into the shared document, and lets one pool
member answer the candidate's pool discovery. The candidate's own purchase then finds the pool,
pays and files the film.

The market fixture gives each node a share without a pool. The patch records those provisioning
requests and has the candidate's `provision_pool_node_share_classified` store the same share with
the signed pool share in a copy of each node. The share is signed by the creator Home's own key.
The bytes of `direct` are also in `elastos-protected-content-contracts/tests/fixtures/rc5-direct`.
