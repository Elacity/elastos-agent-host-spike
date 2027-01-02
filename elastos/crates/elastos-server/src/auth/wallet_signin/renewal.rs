//! The renewal of a wallet sign-in. It is in a file of its own, and the row that
//! says "refreshed" is in the sign-in file, which is written second. When that
//! fails, the renewal is taken back. Only when Home itself stops between the two
//! writes does the renewal stay without its row. Nobody has got a token then.

use super::*;

/// Renews a session and saves its row, under the lock of the sign-in file. What
/// this look finds ended is left to the commit of that file, which also takes
/// back the pages served to it.
pub(in crate::auth) fn renew_with_row(
    data: &Path,
    grant: AuthSessionGrantV1,
    event: RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    let event = sign_audit_event(data, event)?;
    let row = event.event_id.clone();
    let mut renewal = mutate_auth_state(data, |auth| {
        let mut now = read(data)?;
        reconcile(&mut now, auth);
        require(now.sessions.iter().any(|live| {
            same_grant(&live.grant, &grant) && session_active(&now, auth, live, now_ts())
        }))?;
        push_audit_event(data, auth, event)?;
        let mut store = read(data)?;
        let mut sessions = store.sessions.iter_mut();
        let live = sessions.find(|live| live.grant.session_id == grant.session_id);
        let before = std::mem::replace(&mut live.ok_or(Refused)?.grant, grant);
        let renewal = Renewal {
            data,
            row,
            before,
            saved: false,
        };
        write(data, &store)?;
        Ok(renewal)
    })?;
    renewal.saved = true;
    Ok(())
}

/// A renewal whose row is not saved yet. Every way out without the row drops it
/// while the lock is still held, and the sign-in gets back the end it had.
struct Renewal<'a> {
    data: &'a Path,
    row: String,
    before: AuthSessionGrantV1,
    saved: bool,
}

impl Renewal<'_> {
    /// An error can also come after the write that saved the row.
    fn has_its_row(&self) -> bool {
        self.saved
            || load_auth_state_unverified(self.data).is_ok_and(|auth| {
                auth.is_some_and(|auth| auth.audit.iter().any(|row| row.event_id == self.row))
            })
    }

    fn take_back(&self) -> anyhow::Result<()> {
        let mut store = read(self.data)?;
        let mut sessions = store.sessions.iter_mut();
        let live = sessions.find(|live| live.grant.session_id == self.before.session_id);
        live.ok_or(Refused)?.grant = self.before.clone();
        write(self.data, &store)
    }
}

impl Drop for Renewal<'_> {
    fn drop(&mut self) {
        if self.has_its_row() {
            return;
        }
        if let Err(error) = self.take_back() {
            tracing::warn!("a wallet sign-in may last longer than its record says: {error:#}");
        }
    }
}
