# Wallet layout smoke, 20-run loop

Commit: 2c8c218da4d71643b1421fcf344f65ac3e8d461c
Tree at that commit: ebd953343992fa326994dabd593624835f9310a1

Command, 20 times, CI unset:

    node scripts/wallet-product-layout-smoke.mjs

Command, 20 times, CI=true:

    CI=true node scripts/wallet-product-layout-smoke.mjs

Result: 20/20 PASS with CI unset and 20/20 PASS with CI=true.
Each run printed PASS for chromium and PASS for webkit.
40 chromium PASS lines, 40 webkit PASS lines, fail=0.
The log started 2026-12-18T10:29:00Z and finished 2026-12-18T11:00:22Z.
Commit 2c8c218da was created at 16:45 +0700. The following commit, 9878fc368, was created at 21:40 +0700. The log ran in that interval, while 2c8c218da was HEAD.

Source log sha256: 9812507d01c8b70fe7fb321c95ed26affe9f4c71de756b520177df96b8e23703

The transcript below is that log. `.audit/` is gitignored, so this file is added to the commit explicitly and the review diff contains the 20/20 lines.

head 2c8c218da4d71643b1421fcf344f65ac3e8d461c
started 2026-12-18T10:29:00Z
=== local run 1 17:29:00 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 1 PASS
=== local run 2 17:29:49 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 2 PASS
=== local run 3 17:30:36 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 3 PASS
=== local run 4 17:31:22 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 4 PASS
=== local run 5 17:32:09 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 5 PASS
=== local run 6 17:32:55 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 6 PASS
=== local run 7 17:33:41 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 7 PASS
=== local run 8 17:34:27 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 8 PASS
=== local run 9 17:35:15 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 9 PASS
=== local run 10 17:36:01 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 10 PASS
=== local run 11 17:36:45 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 11 PASS
=== local run 12 17:37:31 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 12 PASS
=== local run 13 17:38:16 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 13 PASS
=== local run 14 17:39:10 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 14 PASS
=== local run 15 17:39:57 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 15 PASS
=== local run 16 17:40:43 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 16 PASS
=== local run 17 17:41:30 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 17 PASS
=== local run 18 17:42:17 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 18 PASS
=== local run 19 17:43:03 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 19 PASS
=== local run 20 17:43:51 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 20 PASS
=== ci run 1 17:44:41 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 1 PASS
=== ci run 2 17:45:29 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 2 PASS
=== ci run 3 17:46:16 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 3 PASS
=== ci run 4 17:47:04 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 4 PASS
=== ci run 5 17:47:52 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 5 PASS
=== ci run 6 17:48:38 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 6 PASS
=== ci run 7 17:49:27 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 7 PASS
=== ci run 8 17:50:16 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 8 PASS
=== ci run 9 17:51:04 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 9 PASS
=== ci run 10 17:51:48 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 10 PASS
=== ci run 11 17:52:32 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 11 PASS
=== ci run 12 17:53:20 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 12 PASS
=== ci run 13 17:54:06 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 13 PASS
=== ci run 14 17:54:52 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 14 PASS
=== ci run 15 17:55:38 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 15 PASS
=== ci run 16 17:56:23 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 16 PASS
=== ci run 17 17:57:09 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 17 PASS
=== ci run 18 17:57:57 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 18 PASS
=== ci run 19 17:58:44 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 19 PASS
=== ci run 20 17:59:34 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 20 PASS
finished 2026-12-18T11:00:22Z fail=0
