//! Home owns a single admitted worker from Ready through reaped exit.
use std::{path::PathBuf, time::Duration};

use anyhow::{ensure, Context, Result};
use elastos_common::worker_load::{
    body_length, Admitted, Load, Loaded, MAX_CHUNK_BYTES, MAX_TOTAL_BYTES,
};
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{timeout_at, Instant},
};

pub(super) async fn load(home: PathBuf, bytes: Vec<u8>) -> Result<Loaded> {
    use crate::{binaries::AdmittedProvider, setup};
    use elastos_runtime::provider::ProviderBridge;

    const WORKER: &str = "elastos-component-worker";
    ensure!(
        (1..=MAX_TOTAL_BYTES).contains(&(bytes.len() as u64)),
        "invalid worker load size"
    );
    let (home, worker, executable) = tokio::task::spawn_blocking(move || {
        let pins = setup::installed_launch_release_pins(&home)?
            .context("worker requires a signed release")?;
        let row = pins.resolve(WORKER, true)?;
        let record = pins.record(&row)?;
        ensure!(
            row.info().install_path.as_deref() == Some("bin/elastos-component-worker"),
            "worker requires its installed path"
        );
        let path = home.join("bin").join(WORKER);
        let worker = AdmittedProvider::admit_path(&home, WORKER, &path)?
            .context("installed worker missing")?;
        ensure!(
            worker.signer_did() == Some(record.signer_did.as_str())
                && worker.checksum() == format!("sha256:{}", record.sha256),
            "worker differs from signed record"
        );
        let authority = worker.authority();
        ensure!(
            authority.rights.is_empty() && authority.engine_rights.is_empty(),
            "worker requires zero rights"
        );
        let executable = worker
            .checked_executable(&home)
            .map_err(anyhow::Error::msg)?;
        Ok::<_, anyhow::Error>((home, worker, executable))
    })
    .await??;
    let confined = ProviderBridge::spawn_path_allow(
        WORKER,
        worker.authority(),
        &executable,
        &home,
        Default::default(),
    )
    .await?;
    let exit = confined
        .bridge()
        .clone_exit_watch()
        .await
        .context("missing worker reaper")?;
    exchange_load(confined.into_worker_channel()?, exit, bytes).await
}

const FRAME: Duration = Duration::from_secs(5);
const EXCHANGE: Duration = Duration::from_secs(30);

// A ready future can win a Tokio timeout even after its deadline.
async fn bounded<T>(end: Instant, op: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let deadline = end.min(Instant::now() + FRAME);
    let value = timeout_at(deadline, op).await??;
    ensure!(Instant::now() < deadline, "worker deadline elapsed");
    Ok(value)
}

async fn exchange_load(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    exit: watch::Receiver<Option<i32>>,
    bytes: Vec<u8>,
) -> Result<Loaded> {
    let end = Instant::now() + EXCHANGE;
    let mut random = [0; 16];
    rand::rngs::OsRng.try_fill_bytes(&mut random)?;
    let expected = Loaded {
        activation: hex::encode(random),
        generation: 1,
        total: bytes.len() as u64,
        digest: Sha256::digest(&bytes).into(),
    };
    for (index, chunk) in bytes.chunks(MAX_CHUNK_BYTES).enumerate() {
        bounded(end, async {
            let mut frame = Vec::new();
            Load {
                activation: expected.activation.clone(),
                generation: expected.generation,
                seq: index as u64 + 1,
                index: index as u64,
                total: expected.total,
                chunk: chunk.to_vec(),
                admitted: (index == 0).then_some(Admitted {
                    digest: expected.digest,
                }),
            }
            .write(&mut frame)?;
            channel.write_all(&frame).await?;
            channel.flush().await?;
            Ok(())
        })
        .await?;
    }
    bounded(end, async {
        let mut header = [0; 4];
        channel.read_exact(&mut header).await?;
        let mut body = vec![0; body_length(header)?];
        channel.read_exact(&mut body).await?;
        ensure!(
            Loaded::decode(&body)? == expected,
            "worker acknowledgement mismatch"
        );
        Ok(())
    })
    .await?;
    close_worker(channel, exit, end).await?;
    Ok(expected)
}

async fn close_worker(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    mut exit: watch::Receiver<Option<i32>>,
    end: Instant,
) -> Result<()> {
    bounded(end, async {
        channel.shutdown().await?;
        ensure!(channel.read(&mut [0]).await? == 0, "extra worker output");
        // The reaper publishes the raw wait word. Only zero is a clean exit.
        let status = *exit.wait_for(Option::is_some).await?;
        ensure!(status == Some(0), "worker failed to exit cleanly");
        Ok(())
    })
    .await
}

#[cfg(test)]
#[path = "worker_load_home_tests.rs"]
mod tests;
