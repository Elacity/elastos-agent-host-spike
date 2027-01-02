//! The jobs that a model service was asked to make.

use super::*;

pub(super) fn job_creates() -> std::sync::MutexGuard<'static, HashSet<JobCreateKey>> {
    let creates = JOB_CREATES.get_or_init(|| Mutex::new(HashSet::new()));
    creates.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) fn job_bindings(data_dir: &Path) -> anyhow::Result<JobBindingsFile> {
    let Some(bytes) = read_hosted_job_bindings(data_dir)? else {
        return Ok(JobBindingsFile {
            schema: "elastos.model.egress-job-bindings/v1".into(),
            bindings: Vec::new(),
        });
    };
    let file: JobBindingsFile = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        file.schema == "elastos.model.egress-job-bindings/v1"
            && file.bindings.len() <= MAX_JOB_BINDINGS
            && file.bindings.iter().all(|binding| {
                binding.job_id.as_deref().is_none_or(valid_job_id)
                    && binding.backend_id.len() == 64
                    && binding
                        .backend_id
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit())
            }),
        "invalid hosted job bindings"
    );
    let mut seen = HashSet::new();
    anyhow::ensure!(
        file.bindings.iter().all(|binding| {
            seen.insert((
                binding.offer_id.as_str(),
                binding.run_id.as_str(),
                binding.request_id.as_str(),
            ))
        }),
        "duplicate hosted job binding"
    );
    Ok(file)
}

pub(super) fn job_binding_time_ms() -> anyhow::Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64)
}

pub(super) fn job_binding_id(request: &EffectRequest) -> anyhow::Result<String> {
    match request.effect.as_str() {
        "job_status" => request
            .job_id
            .as_deref()
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("job id unavailable")),
        "job_cancel" => {
            let body: serde_json::Value = serde_json::from_slice(&request.body)?;
            body.get("job_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| anyhow::anyhow!("job id unavailable"))
        }
        _ => anyhow::bail!("job binding unavailable"),
    }
}

pub(super) fn is_job_of(binding: &JobBinding, request: &EffectRequest) -> bool {
    binding.offer_id == request.offer_id
        && binding.run_id == request.run_id
        && binding.request_id == request.request_id
}

pub(super) fn current_job_binding(
    data_dir: &Path,
    request: &EffectRequest,
    backend_id: &str,
) -> anyhow::Result<()> {
    let job_id = job_binding_id(request)?;
    anyhow::ensure!(valid_job_id(&job_id), "invalid hosted job id");
    let now = job_binding_time_ms()?;
    let file = job_bindings(data_dir)?;
    anyhow::ensure!(
        file.bindings.iter().any(|binding| {
            is_job_of(binding, request)
                && binding.job_id.as_deref() == Some(job_id.as_str())
                && binding.backend_id == backend_id
                && binding.recorded_at_ms <= now
                && now - binding.recorded_at_ms <= JOB_BINDING_LIFETIME_MS
        }),
        "hosted job result unavailable"
    );
    Ok(())
}

pub(super) fn recorded_job_create(
    data_dir: &Path,
    request: &EffectRequest,
    backend_id: &str,
) -> anyhow::Result<Option<String>> {
    let now = job_binding_time_ms()?;
    let file = job_bindings(data_dir)?;
    let Some(binding) = file.bindings.iter().find(|one| is_job_of(one, request)) else {
        return Ok(None);
    };
    let job_id = binding
        .job_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("hosted job create settlement unknown"))?;
    anyhow::ensure!(
        binding.recorded_at_ms <= now
            && now - binding.recorded_at_ms <= JOB_BINDING_LIFETIME_MS
            && binding.backend_id == backend_id,
        "hosted job result expired or backend changed"
    );
    Ok(Some(job_id.to_string()))
}

pub(super) fn job_create_has_capacity(
    data_dir: &Path,
    request: &EffectRequest,
    pending: usize,
) -> anyhow::Result<JobBindingsFile> {
    let now = job_binding_time_ms()?;
    let mut file = job_bindings(data_dir)?;
    anyhow::ensure!(
        !file.bindings.iter().any(|one| is_job_of(one, request)),
        "hosted job create already recorded"
    );
    // Unknown attempts stay until upstream settlement can be reconciled. The
    // bounded journal fails closed rather than allowing a duplicate create.
    file.bindings.retain(|binding| {
        binding.job_id.is_none()
            || (binding.recorded_at_ms <= now
                && now - binding.recorded_at_ms <= JOB_BINDING_LIFETIME_MS)
    });
    anyhow::ensure!(
        file.bindings.len().saturating_add(pending) < MAX_JOB_BINDINGS,
        "hosted job bindings full"
    );
    // All incoming identifiers are bounded to 256 bytes and job IDs to 512.
    anyhow::ensure!(
        serde_json::to_vec(&file)?
            .len()
            .saturating_add(1600usize.saturating_mul(pending.saturating_add(1)))
            <= MAX_JOB_BINDINGS_BYTES,
        "hosted job bindings full"
    );
    Ok(file)
}

pub(super) fn reserve_job_create(
    data_dir: &Path,
    request: &EffectRequest,
) -> anyhow::Result<JobCreateReservation> {
    let key = (
        request.offer_id.clone(),
        request.run_id.clone(),
        request.request_id.clone(),
    );
    let mut pending = job_creates();
    anyhow::ensure!(
        !pending.contains(&key),
        "hosted job create already in flight"
    );
    job_create_has_capacity(data_dir, request, pending.len())?;
    pending.insert(key.clone());
    Ok(JobCreateReservation(key))
}

pub(super) fn mark_job_create_attempt(
    data_dir: &Path,
    request: &EffectRequest,
    backend_id: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(backend_id.len() == 64, "invalid hosted job backend");
    let _pending = job_creates();
    let mut file = job_create_has_capacity(data_dir, request, 0)?;
    let now = job_binding_time_ms()?;
    file.bindings.push(JobBinding {
        offer_id: request.offer_id.clone(),
        run_id: request.run_id.clone(),
        request_id: request.request_id.clone(),
        job_id: None,
        backend_id: backend_id.to_string(),
        recorded_at_ms: now,
    });
    write_hosted_job_bindings(data_dir, &serde_json::to_vec(&file)?)
}

/// For an attempt that reached nobody: the same request may be made again.
pub(super) fn forget_job_create_attempt(
    data_dir: &Path,
    request: &EffectRequest,
) -> anyhow::Result<()> {
    let _pending = job_creates();
    let mut file = job_bindings(data_dir)?;
    file.bindings
        .retain(|one| one.job_id.is_some() || !is_job_of(one, request));
    write_hosted_job_bindings(data_dir, &serde_json::to_vec(&file)?)
}

pub(super) fn record_job_create(
    data_dir: &Path,
    request: &EffectRequest,
    backend_id: &str,
    body: &[u8],
) -> anyhow::Result<()> {
    let response: serde_json::Value = serde_json::from_slice(body)?;
    let job_id = response
        .get("job_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("hosted create result has no job id"))?;
    anyhow::ensure!(valid_job_id(job_id), "invalid hosted create job id");
    anyhow::ensure!(backend_id.len() == 64, "invalid hosted job backend");
    let _pending = job_creates();
    let mut file = job_bindings(data_dir)?;
    let now = job_binding_time_ms()?;
    let binding = file
        .bindings
        .iter_mut()
        .find(|one| is_job_of(one, request))
        .ok_or_else(|| anyhow::anyhow!("hosted job create attempt unavailable"))?;
    anyhow::ensure!(
        binding.job_id.is_none() && binding.backend_id == backend_id,
        "hosted job create attempt changed"
    );
    binding.job_id = Some(job_id.to_string());
    binding.recorded_at_ms = now;
    write_hosted_job_bindings(data_dir, &serde_json::to_vec(&file)?)
}
