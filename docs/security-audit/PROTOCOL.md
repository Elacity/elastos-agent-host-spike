# Internal audit protocol

Each reviewer family registered in `audit_record.rs` starts from the same commit, tree and [scope](SCOPE.json). Each family records its own evidence before it sees another verdict. Use [the principles](../../PRINCIPLES.md) to identify the owner of each decision.

In wave 1, check the code present on the selected tree. In wave 2, review each file list change and its effects across surfaces before updating `REVIEWED`, the scope digest in `audit_record.rs`. The digest covers the compact JSON array `[surfaces, outside]`. The first element contains the six path lists in the surface order below. The second is an object sorted by reason. Each list in both elements is sorted by path. Repeat affected checks after each fix. A missing path, untested required build or unresolved blocking finding means HOLD.

| Surface | Decision to verify |
| --- | --- |
| admission | Bind the approved identity and signature to the exact bytes loaded, including after restart. Check both decision files named in [the inventory rules](../TRUSTED-CODE.md). |
| confinement | Trace the worker and provider from the launch decision to the actual process, inherited handles and permitted operations. |
| embedded-loader | Verify the signed module and its dependencies before execution. Exercise the guest fixture. |
| enclave-wipe | Check key custody, inheritance, memory protection and cleanup on each exit. |
| paid-proof | Trace a grant and a refusal from the access request through the proof check to release of the protected content. |
| sign-in-and-updates | Trace each way to sign in, each session and permission token, and each update from the request to the effect. Check that an ended session, a revoked permission and an unsigned release have none. |

The program carries the digest of these file lists and refuses a record with other lists. No surface contains messages between Homes, and `outside` in the scope names every other trusted file that no surface covers, each under its reason. A review does not speak for either. A trusted file that stands in neither list is refused.

A file leaves the scope only when it is deleted or moved in the code; a moved file is listed at its new place. It never leaves because a record grew too large. Then the record says things more briefly, or its limit, `MAX_REVIEW_BYTES` in `signature_envelope.rs`, is raised with a reason. That limit is for the signed review only: app catalogs and all other signed envelopes keep their smaller ones. Today it is 133 KiB, because the scope has grown to 436 entries: enough for every file of the scope, six families and 60 findings in long words, with about a quarter to spare.

## Checklist for every family and surface

Record the command, expected result, observed result and evidence for each row. Explain any row that does not apply.

1. Trace all callers and sibling entry points to the same authority check.
2. Exercise debug and release builds on macOS and Linux x86_64, including static musl. Check unsupported targets with warnings as errors.
3. Run the installed two-process journey and verify both process identities and the observed effect.
4. Interrupt each pair of writes between commits. Restart and check the durable state.
5. List lock order and deadlines. Exercise concurrent requests, cancellation and races.
6. Refuse a call and drop a reply. Check state, cleanup and safe retry in both cases.
7. Check byte, time and concurrency limits at the limit and one past it. Measure resource use.
8. Exercise upgrade, downgrade, file replacement and inode reuse. Verify the object actually opened.
9. Reproduce each defect by a failing assertion on the parent. Remove the fix and show the same test fails again.
10. Check that the remedy corrects the cause and preserves ordinary use and recovery.
11. Reconcile grants, revocations and effects with the authority ledger for both users and agents.
12. Repeat with a populated Home. Check existing data, permissions and user choices.
13. Compare files actually opened by each confined program with its grant, including startup and failure paths.

## Decisions and disclosure

Keep raw evidence, draft reports and open findings in the [private advisory](https://github.com/elastos/elastos-runtime-ghsa-wgx8-qf6g-cj4h) or its restricted workspace. The human owner decides disputed severity and disclosure timing.

Two entries of `SECURITY.md` may stay open: a Low finding, and the Medium entry `Runtime owns Carrier admission`, which describes a boundary. The person who signs accepts each one by its exact heading.

Rate broad loss of control or key exposure Critical, a material unauthorized effect High, a constrained impact Medium and a minor issue Low. Fix every Critical and High finding. Fix every Medium finding that affects security or changed code. Only Low findings and non-security Medium findings in unchanged code qualify for `AcceptedFollowUp`. Each follow-up needs a human decision and a tracking issue. Record a passing regression test for each fix.

Each family submits its own report. Its first line is `# SEC-AUD / <family>`, with the name that the record uses, and the report counts for that family only. A family judges a surface only when it wrote at most 10% of its product code and no fix for a finding of this review there. At least two such families must give each surface a PASS on the final tree. A family that wrote more may read the surface too; its PASS does not count. The record names every family that read a surface, with its share.

## The signed record

The record is one JSON file. `elastos security sign-review` refuses it when a field is missing or unknown.

| Field | Content |
| --- | --- |
| `schema` | `elastos.security-audit.record/v1` |
| `commit` | The reviewed commit, 40 lowercase hex digits. Every report names it. |
| `surfaces` | The six surfaces, without `outside`: `name` and `files`, exactly the files in [the scope](SCOPE.json). Each file is a list of two texts: its path and the SHA-256 of its bytes, `["path", "sha256"]` |
| `reviewers` | Each family that took part, once: `family`, `model`, `verdict` (`PASS`), `read`, `report_path` and `report_sha256`. `read` has one row for each surface that the family read: `surface`, `written_percent` (its share of the product code, 0 to 100, rounded up) and `repaired` (whether it wrote a fix there) |
| `declined` | Families that were asked and declined to review, or an empty list |
| `findings` | Each finding: `id`, `severity`, `status` (`Fixed` or `AcceptedFollowUp`), `regression_test`, `tracking_issue`, `security` and `changed_code`. An entry that stays open in `SECURITY.md` uses its heading as `id`. |
| `human_signoff` | `custodian_did`: the public key of the person who signs |

The person signs on their own computer with their own key, which no AI and no build machine holds:

```sh
elastos security sign-review review.json --repo . --key my.key --out docs/security-audit/SEC-AUD-record.sig.json
```

The command first shows the commit, the reports and the findings. It signs after the person types `SIGN`. Anyone can then check the result with `elastos security verify-audit`.

## Canonical report

After verification, deployment and disclosure approval, archive only cleared reports in `reports/<family>-v3.md`. Use UTF-8 without a BOM, LF endings, one final newline and these headings in order. Hash the exact file bytes with SHA-256 and record the lowercase hex digest and repository path in `SEC-AUD-record.sig.json`. The human custodian reviews the evidence and signs offline.

```markdown
# SEC-AUD / <family>
## Candidate
<model, commit, tree, scope digest, wave, platforms>
## Independence
<authorship exclusions and independent reviewers for each fix>
## Checks
<surface in scope order, checklist number, command, expected, observed, evidence>
## Findings
<ID, surface, severity, disposition, fix and regression test or approved issue>
## Verdict
<PASS or HOLD and reason for each reviewed surface, then overall verdict>
```
