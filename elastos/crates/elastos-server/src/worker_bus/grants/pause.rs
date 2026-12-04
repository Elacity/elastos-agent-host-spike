#![cfg(test)]

use std::sync::atomic::{AtomicBool, Ordering};

impl super::HomeGrants {
    pub fn arm_after_mint(&self) {
        self.arm(&self.after_mint, &self.arrived_mint);
    }

    pub fn arm_between(&self) {
        self.arm(&self.between, &self.arrived_between);
    }

    pub fn arm_before_save(&self) {
        self.arm(&self.before_save, &self.arrived_save);
    }

    pub async fn wait_after_mint(&self) -> bool {
        self.wait_arrived(&self.arrived_mint).await
    }

    pub async fn wait_between(&self) -> bool {
        self.wait_arrived(&self.arrived_between).await
    }

    pub async fn wait_before_save(&self) -> bool {
        self.wait_arrived(&self.arrived_save).await
    }

    pub fn release_after_mint(&self) {
        self.after_mint.store(false, Ordering::Release);
    }

    pub fn release_between(&self) {
        self.between.store(false, Ordering::Release);
    }

    pub fn release_before_save(&self) {
        self.before_save.store(false, Ordering::Release);
    }

    pub fn arm_during_unbind(&self) {
        self.arm(&self.during_unbind, &self.arrived_unbind);
    }

    pub async fn wait_during_unbind(&self) -> bool {
        self.wait_arrived(&self.arrived_unbind).await
    }

    pub fn release_during_unbind(&self) {
        self.during_unbind.store(false, Ordering::Release);
    }

    fn arm(&self, flag: &AtomicBool, arrived: &AtomicBool) {
        arrived.store(false, Ordering::Release);
        flag.store(true, Ordering::Release);
    }

    async fn wait_arrived(&self, arrived: &AtomicBool) -> bool {
        for _ in 0..400 {
            if arrived.load(Ordering::Acquire) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        false
    }

    pub(super) async fn pause(&self, flag: &AtomicBool, arrived: &AtomicBool) {
        if !flag.load(Ordering::Acquire) {
            return;
        }
        arrived.store(true, Ordering::Release);
        while flag.load(Ordering::Acquire) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        arrived.store(false, Ordering::Release);
    }
}
