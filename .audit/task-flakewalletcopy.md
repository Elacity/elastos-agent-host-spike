# Wallet layout smoke, 20-run loop

Commit: 0a9288b7add2c03bbd1d6c57814c0add1934a4fe
Tree at that commit: 4325a78c4ab381bcd5366cc6399bb6fea3ff5730

Command, 20 times, CI unset:

    node scripts/wallet-product-layout-smoke.mjs

Command, 20 times, CI=true:

    CI=true node scripts/wallet-product-layout-smoke.mjs

Result: 20/20 PASS with CI unset and 20/20 PASS with CI=true.
Each run printed PASS for chromium and PASS for webkit.
40 chromium PASS lines, 40 webkit PASS lines, fail=0.
The log started 2026-12-18T18:37:35Z and finished 2026-12-18T19:09:17Z.
Commit 0a9288b7a was created at 2026-12-19 01:28:12 +0700 (2026-12-18 18:28:12Z). The log started at 2026-12-18T18:37:35Z, while that commit was HEAD and the worktree was clean.

node --test scripts/lib/wallet-copy-feedback.test.mjs scripts/lib/browser-wait-timeout.test.mjs
at this commit and tree: 11 passed, 0 failed. It started 2026-12-18T18:37:10Z. The runner reported duration_ms 4373.2685.

Source log sha256: c211762d5e00f4944cc38df01445c586acf873f309c3e8bd9eefc6fcc6eabb18

The transcript below is that log. `.audit/` is gitignored, so this file is added to the commit explicitly and the review diff contains the 20/20 lines.

head 0a9288b7add2c03bbd1d6c57814c0add1934a4fe
tree 4325a78c4ab381bcd5366cc6399bb6fea3ff5730
started 2026-12-18T18:37:35Z
=== local run 1 01:37:35 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 1 PASS
=== local run 2 01:38:15 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 2 PASS
=== local run 3 01:38:58 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 3 PASS
=== local run 4 01:39:41 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 4 PASS
=== local run 5 01:40:23 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 5 PASS
=== local run 6 01:41:18 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 6 PASS
=== local run 7 01:42:03 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 7 PASS
=== local run 8 01:43:14 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 8 PASS
=== local run 9 01:44:00 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 9 PASS
=== local run 10 01:44:43 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 10 PASS
=== local run 11 01:45:37 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 11 PASS
=== local run 12 01:46:50 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 12 PASS
=== local run 13 01:47:47 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 13 PASS
=== local run 14 01:49:00 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 14 PASS
=== local run 15 01:50:14 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 15 PASS
=== local run 16 01:50:58 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 16 PASS
=== local run 17 01:51:41 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 17 PASS
=== local run 18 01:52:25 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 18 PASS
=== local run 19 01:53:09 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 19 PASS
=== local run 20 01:53:54 CI=unset ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
local run 20 PASS
=== ci run 1 01:54:34 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 1 PASS
=== ci run 2 01:55:17 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 2 PASS
=== ci run 3 01:56:10 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 3 PASS
=== ci run 4 01:56:54 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 4 PASS
=== ci run 5 01:57:38 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 5 PASS
=== ci run 6 01:58:22 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 6 PASS
=== ci run 7 01:59:06 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 7 PASS
=== ci run 8 01:59:49 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 8 PASS
=== ci run 9 02:00:32 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 9 PASS
=== ci run 10 02:01:13 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 10 PASS
=== ci run 11 02:01:56 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 11 PASS
=== ci run 12 02:02:39 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 12 PASS
=== ci run 13 02:03:22 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 13 PASS
=== ci run 14 02:04:05 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 14 PASS
=== ci run 15 02:04:49 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 15 PASS
=== ci run 16 02:05:35 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 16 PASS
=== ci run 17 02:06:19 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 17 PASS
=== ci run 18 02:07:04 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 18 PASS
=== ci run 19 02:07:48 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 19 PASS
=== ci run 20 02:08:34 CI=true ===
wallet-product-layout-smoke: PASS chromium (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
wallet-product-layout-smoke: PASS webkit (dashboard, Send, Receive, preferences, clipboard, connector, default, recovery, rename, delete, create/import Cancel, late result and peer names)
Browser launch summary: 0 relaunch(es); limit 3; PASS
ci run 20 PASS
finished 2026-12-18T19:09:17Z fail=0
