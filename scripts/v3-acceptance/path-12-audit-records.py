"""Path 12: security audit records (SEC-AUD)."""
from v3home import ROOT, Case, NotConnected, said

with Case("SEC-AUD") as case:
    with case.check("SEC-AUD") as proven:
        home = case.home().install()
        record = ROOT / "docs/security-audit/v3.0-audit.envelope.json"
        if not home.has_command("security", "verify-audit"):
            raise NotConnected("the installed program has no `elastos security verify-audit`, so nobody can check the "
                               "signed review record")
        assert record.is_file(), "the command exists, but there is no signed review record to check"
        code, out, err = home.command("security", "verify-audit", record, "--repo", ROOT)
        assert code == 0, f"the signed review record does not verify: {said(err or out)}"
        raise NotConnected("the record verifies; the SEC-AUD owner adds the test: one changed byte is refused")
