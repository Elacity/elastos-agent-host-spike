//! The live permit counter exists only on the calls-enabled Home.
use super::tests::{ack, arm_bus, assert_bus_reservation_held, control_frame, frame, receive};
use super::*;
use crate::worker_resident::bus_permits_available;
use tokio::io::duplex;

#[tokio::test(start_paused = true)]
async fn bus_reservation_lasts_until_reap_on_return_and_error() -> Result<()> {
    if !crate::binaries::run_isolated(
        "runtime::worker_load_home::reservation_tests::bus_reservation_lasts_until_reap_on_return_and_error",
    ) {
        return Ok(());
    }
    use elastos_common::worker_load::bus::MAX_PAYLOAD;
    use elastos_common::worker_load::Event::{Ended, GuestReady};
    for case in ["returned", "fault"] {
        note_bus_budget(2, 0, 0);
        let (io, mut peer) = duplex(4096);
        let (sender, exit) = watch::channel(None);
        let (done, result) = oneshot::channel();
        let json = crate::runtime::tests::component_manifest_json("app");
        let _calls = arm_bus(false);
        let (run, start, _control) = request(json.as_bytes(), TestStop::Cooperate)?;
        let task = tokio::spawn(super::exchange_load(
            io,
            exit,
            vec![42],
            Some(run),
            done,
            |_| {},
        ));
        let ask = ack(receive(&mut peer).await);
        let receipt = Loaded::decode(&serde_json::to_vec(&ask)?)?;
        peer.write_all(&frame(ask)).await?;
        let _run = control_frame(&mut peer).await;
        let returned = if case == "fault" {
            peer.write_all(&[0xff, 0, 0, 0]).await?;
            let error = result.await?.unwrap_err();
            assert_eq!(error.to_string(), "invalid worker length");
            assert_eq!(peer.read(&mut [0]).await?, 0);
            None
        } else {
            let mut bytes = Vec::new();
            receipt.write_event(&mut bytes, 2, GuestReady)?;
            receipt.write_event(&mut bytes, 3, Ended(Outcome::Returned))?;
            peer.write_all(&bytes).await?;
            start.await?;
            peer.shutdown().await?;
            Some(result)
        };
        // Paused time advances only after runnable work and blocking cleanup
        // finish. A single yield could leave the owner queued behind this test.
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(bus_permits_available(), 24 * MAX_PAYLOAD, "{case}");
        assert!(!task.is_finished(), "finished before reap: {case}");
        sender.send(Some(0))?;
        if let Some(result) = returned {
            assert!(matches!(result.await??, Either::Right(Outcome::Returned)));
        }
        task.await?;
        assert_bus_reservation_held();
        assert_eq!(
            bus_permits_available(),
            32 * MAX_PAYLOAD,
            "reservation released after reap"
        );
    }
    Ok(())
}
