//! Local viewer sessions of a direct release, and the limits this process
//! sets on itself before it holds a key.

use elastos_protected_content_contracts::{PlaybackIsolationTierV1, ProtectionExecutionPolicyV1};
use elastos_protected_content_custody::reconstruct_content_key_for_object_session_v2;
use elastos_protected_content_provider_contracts::{
    ProviderFailureCodeV1, ValidatedDecryptProviderRequestV1, DECRYPT_PROVIDER_REQUEST_SCHEMA_V1,
    DECRYPT_PROVIDER_RESPONSE_SCHEMA_V1,
};
use serde_json::json;

use super::{
    open_session_content, reconstruct_media_decrypt_session_v2, DecryptProvider, OpenedSession,
    PreparedRecipientEntry, ProviderResponse, Refusal, PROTECTED_CONTENT_DECRYPT_PROVIDER_TARGET,
    PROVIDER_VERSION,
};

impl DecryptProvider {
    pub(super) fn status(&self) -> ProviderResponse {
        let isolation = if self.confined {
            PlaybackIsolationTierV1::NativeSandboxed.as_str()
        } else {
            "none"
        };
        ProviderResponse::ok(json!({
            "provider": PROTECTED_CONTENT_DECRYPT_PROVIDER_TARGET,
            "version": PROVIDER_VERSION,
            "configured": self.state.is_some(),
            "supported_operations": [
                "status",
                "prepare_recipient",
                "open_viewer_session",
                "read_viewer_media_part",
                "cancel_prepared_recipient",
                "close_viewer_session",
                "read_viewer_object_chunk",
                "prepare_recipient_v2",
                "open_viewer_session_v2",
                "read_viewer_media_part_sealed",
                "read_viewer_object_chunk_sealed",
                "open_local_pool_viewer_session",
                "shutdown"
            ],
            "request_schema": DECRYPT_PROVIDER_REQUEST_SCHEMA_V1,
            "response_schema": DECRYPT_PROVIDER_RESPONSE_SCHEMA_V1,
            "isolation_tier": isolation,
        }))
    }
}

/// The provider of this process, once the process has closed itself in.
pub(super) fn confined_provider() -> DecryptProvider {
    if confine_process().is_err() {
        std::process::exit(1);
    }
    let mut provider = DecryptProvider::new();
    provider.confined = true;
    provider
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
fn confine_process() -> Result<(), &'static str> {
    Err("unsupported_platform")
}

/// Keeps only the three protocol descriptors and allows no new one. No core
/// file is written and no debugger attaches.
#[cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn confine_process() -> Result<(), &'static str> {
    let limit = |value| libc::rlimit {
        rlim_cur: value,
        rlim_max: value,
    };
    let mut core = limit(0);
    let mut files = limit(0);
    unsafe {
        if libc::getrlimit(libc::RLIMIT_CORE, &mut core) != 0
            || libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) != 0
        {
            return Err("limits");
        }
        let end = libc::c_int::try_from(files.rlim_cur).unwrap_or(libc::c_int::MAX);
        for descriptor in 3..end.min(1 << 16) {
            libc::close(descriptor);
        }
    }
    // The random source may open its device once.
    let mut probe = [0u8; 32];
    getrandom::getrandom(&mut probe).map_err(|_| "random_source")?;
    // At 1 Linux hands no crash to a crash program either.
    let most = if cfg!(target_os = "linux") { 1 } else { 0 };
    core = limit(core.rlim_max.min(most));
    unsafe {
        if libc::setrlimit(libc::RLIMIT_CORE, &core) != 0 {
            return Err("core_limit");
        }
        if libc::setrlimit(libc::RLIMIT_NOFILE, &limit(0)) != 0 {
            return Err("descriptor_limit");
        }
    }
    confine_platform()
}

#[cfg(target_os = "macos")]
fn confine_platform() -> Result<(), &'static str> {
    if unsafe { libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0) } != 0 {
        return Err("deny_attach");
    }
    Ok(())
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn confine_platform() -> Result<(), &'static str> {
    let mut filter = closing_filter();
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(|_| "filter")?,
        filter: filter.as_mut_ptr(),
    };
    unsafe {
        if libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) != 0 {
            return Err("dumpable");
        }
        // Inside the Runtime's box this is already set and cannot be asked again.
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        if libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) != 0 {
            return Err("filter");
        }
    }
    Ok(())
}

/// Refuses every way to open a file, and any further change of this process.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn closing_filter() -> Vec<libc::sock_filter> {
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;
    let bpf = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let kill = bpf(0x06, 0, 0, libc::SECCOMP_RET_KILL_PROCESS);
    let refuse = bpf(0x06, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EPERM as u32);
    let mut filter = vec![
        bpf(0x20, 0, 0, 4),
        bpf(0x15, 1, 0, ARCH),
        kill,
        bpf(0x20, 0, 0, 0),
        bpf(0x35, 0, 1, 0x4000_0000),
        kill,
    ];
    let calls = [
        libc::SYS_openat,
        libc::SYS_openat2,
        libc::SYS_open_by_handle_at,
        libc::SYS_prctl,
        libc::SYS_seccomp,
        libc::SYS_prlimit64,
        libc::SYS_socket,
        libc::SYS_io_uring_setup,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_open,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_creat,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_setrlimit,
    ];
    for call in calls {
        filter.extend([bpf(0x15, 0, 1, call as u32), refuse]);
    }
    filter.push(bpf(0x06, 0, 0, libc::SECCOMP_RET_ALLOW));
    filter
}

/// Opens a session for a recipient that the trusted Runtime prepared. Its
/// parts go back in clear over the local pipes until the session ends.
pub(super) fn open_local_pool_session(
    request: &ValidatedDecryptProviderRequestV1,
    prepared: &PreparedRecipientEntry,
    now_unix_seconds: u64,
) -> Result<OpenedSession, Refusal> {
    if prepared.declared_runtime_issuer.is_some() {
        return Err(Refusal::Typed(ProviderFailureCodeV1::InvalidRequest));
    }
    let mismatch = || Refusal::Typed(ProviderFailureCodeV1::BindingMismatch);
    let operation = request
        .authenticated_runtime_release_operation_v2()
        .map_err(|_| Refusal::Invalid)?;
    let recipient = operation.local_recipient().ok_or_else(mismatch)?;
    if operation.execution_policy() != ProtectionExecutionPolicyV1::LocalProviderV1
        || operation.delivery_key().is_some()
        || recipient.isolation_tier() != PlaybackIsolationTierV1::NativeSandboxed
        || !recipient.attestation_evidence().is_empty()
        || &prepared.protected_content_binding != operation.binding()
        || prepared.action != operation.action()
        || recipient.identity() != &prepared.recipient_identity
        || recipient.public_key() != prepared.recipient_public_key
        || operation.rights_request().request().recipients()
            != std::slice::from_ref(&prepared.recipient_identity)
    {
        return Err(mismatch());
    }
    let invalid = |_| Refusal::Invalid;
    let commitment = request.content_key_commitment().map_err(invalid)?;
    let contributions = request.signed_node_contributions().map_err(invalid)?;
    let receipt = request.signed_terminal_receipt().map_err(invalid)?;
    let issuer = request.expected_terminal_issuer().map_err(invalid)?;
    let content = open_session_content(
        request,
        operation.binding(),
        operation.policy_body().content_access_id(),
        || {
            reconstruct_content_key_for_object_session_v2(
                operation,
                commitment,
                contributions,
                receipt,
                issuer,
                &prepared.recipient_secret,
                now_unix_seconds,
            )
            .map_err(|_| ProviderFailureCodeV1::BindingMismatch)
        },
        || reconstruct_media_decrypt_session_v2(request, operation, prepared, now_unix_seconds),
    )?;
    let expires_at = operation.session_expires_at().min(prepared.expires_at);
    Ok((content, expires_at, None))
}
