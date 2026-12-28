# Recovery Kits of ElastOS 2.0.2

`kits-of-2.0.2.json` holds the two files that 2.0.2 gives a person under **System >
Security > Download Recovery Kit**: without a password, and with one. The code of the tag
`v2.0.2` wrote both itself; nothing in them was written by hand. The person has a Profile
and one address in Wallet. All keys in them were made for a test; nobody uses them.

To write them again: apply `kits-of-2.0.2.patch` to the source of `v2.0.2`, run
`cargo test -p elastos-server --lib -- --nocapture write_the_kits_of_this_version` there, and
put the two printed files into `kits-of-2.0.2.json`.
