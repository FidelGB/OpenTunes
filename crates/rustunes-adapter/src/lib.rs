//! Safe boundary around the upstream rustunes typed engine.
//!
//! OpenTunes owns scheduling, catalog identity, and policy. rustunes owns the
//! low-level iPhone Music protocol, device sessions, verification, and its
//! resumable journal. Never bypass this adapter from domain or API crates.
use anyhow::Result;
use rustunes::engine::{Config as EngineConfig, DeviceConfig, Engine};
use std::{
    ffi::OsString,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use rustunes::engine::{SelectionOptions, SyncOutcome, SyncRequest, SyncResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Usb,
    Wifi { address: Option<IpAddr> },
}

#[derive(Debug, Clone)]
pub struct AdapterConfig {
    pub device_identifier: Option<String>,
    pub usbmuxd_socket: Option<OsString>,
    pub transport: Transport,
    pub remembered_devices_dir: PathBuf,
    pub device_locks_dir: PathBuf,
}

pub struct RustunesAdapter {
    engine: Engine,
    cancelled: Arc<AtomicBool>,
}

impl RustunesAdapter {
    pub fn new(config: AdapterConfig) -> Result<Self> {
        let mut device = DeviceConfig::new(config.device_identifier, config.usbmuxd_socket)?;
        if let Transport::Wifi { address } = config.transport {
            device = device.over_wifi(address, Some(config.remembered_devices_dir));
        }
        device = device.locked_in(Some(config.device_locks_dir));
        let cancelled = Arc::new(AtomicBool::new(false));
        let engine = Engine::quiet(EngineConfig {
            device,
            deadline: None,
            cancelled: Arc::clone(&cancelled),
        });
        Ok(Self { engine, cancelled })
    }

    /// Run upstream's verified sync workflow. The caller must serialize all
    /// writes globally and provide private, persistent state/snapshot/journal paths.
    pub async fn sync(&mut self, request: SyncRequest<'_>) -> Result<SyncResult> {
        self.engine.sync(request).await
    }

    /// Request cooperative cancellation; reconcile the upstream journal before
    /// scheduling another write for this device.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Inspect the connected phone's sync readiness without mutating it.
    /// The trace directory must be new and private to this inspection.
    pub async fn check_device(&self, state: &Path, trace: &Path) -> Result<serde_json::Value> {
        self.engine.check_device(state, trace).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter_config() -> AdapterConfig {
        AdapterConfig {
            device_identifier: None,
            usbmuxd_socket: None,
            transport: Transport::Usb,
            remembered_devices_dir: PathBuf::from("/state/remembered"),
            device_locks_dir: PathBuf::from("/state/locks"),
        }
    }

    #[test]
    fn adapter_constructs_without_probing_for_a_phone() {
        let adapter = RustunesAdapter::new(adapter_config()).expect("engine config is valid");
        assert!(!adapter.is_cancelled());
    }
}
