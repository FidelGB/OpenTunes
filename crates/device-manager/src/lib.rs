//! Device registration and pairing-state policy.
//!
//! Discovery and the lockdown/usbmuxd handshake remain transport responsibilities.
//! Discovery alone is never treated as proof that a device is paired.
use sha2::{Digest, Sha256};
use state_store::{DeviceRecord, StateStore, StoreError};
use thiserror::Error;

pub mod usb_pairing;
pub use usb_pairing::{UsbPairingConfig, UsbPairingError, UsbPairingResult, pair_usb_device};

const IDENTITY_DOMAIN: &[u8] = b"opentunes:device-identity:v1\0";

#[derive(Debug, Error)]
pub enum DeviceManagerError {
    #[error("hardware identifier must contain 1..=512 non-control bytes")]
    InvalidHardwareIdentifier,
    #[error("invalid pairing-state transition: {from} -> {to}")]
    InvalidPairingTransition { from: String, to: String },
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Deterministic privacy-preserving identity. The raw transport identifier is discarded.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DeviceIdentity {
    hardware_identifier_hash: String,
}

impl DeviceIdentity {
    pub fn from_transport_identifier(identifier: &str) -> Result<Self, DeviceManagerError> {
        let canonical = identifier.trim();
        if canonical.is_empty() || canonical.len() > 512 || canonical.chars().any(char::is_control)
        {
            return Err(DeviceManagerError::InvalidHardwareIdentifier);
        }
        let mut digest = Sha256::new();
        digest.update(IDENTITY_DOMAIN);
        digest.update(canonical.as_bytes());
        let hardware_identifier_hash = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            hardware_identifier_hash,
        })
    }

    pub fn digest(&self) -> &str {
        &self.hardware_identifier_hash
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingState {
    Unknown,
    Paired,
    Unpaired,
    Error,
}

impl PairingState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Paired => "paired",
            Self::Unpaired => "unpaired",
            Self::Error => "error",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "unknown" => Some(Self::Unknown),
            "paired" => Some(Self::Paired),
            "unpaired" => Some(Self::Unpaired),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

pub struct DeviceManager;

impl DeviceManager {
    /// Idempotently register a discovered device; this does not imply trust or pairing.
    pub fn register(
        store: &mut StateStore,
        identity: &DeviceIdentity,
        display_name: Option<&str>,
        observed_at: &str,
    ) -> Result<DeviceRecord, DeviceManagerError> {
        Ok(store.register_device(identity.digest(), display_name, observed_at)?)
    }

    /// Call only after a transport backend completes and verifies the pairing handshake.
    pub fn confirm_paired(
        store: &mut StateStore,
        device_id: &str,
        at: &str,
    ) -> Result<(), DeviceManagerError> {
        Self::transition(
            store,
            device_id,
            &[
                PairingState::Unknown,
                PairingState::Unpaired,
                PairingState::Error,
            ],
            PairingState::Paired,
            at,
        )
    }

    /// A connection error must not downgrade a device already known to be paired.
    pub fn record_pairing_error(
        store: &mut StateStore,
        device_id: &str,
        at: &str,
    ) -> Result<(), DeviceManagerError> {
        Self::transition(
            store,
            device_id,
            &[PairingState::Unknown, PairingState::Unpaired],
            PairingState::Error,
            at,
        )
    }

    /// Call only after an explicit successful unpair operation.
    pub fn confirm_unpaired(
        store: &mut StateStore,
        device_id: &str,
        at: &str,
    ) -> Result<(), DeviceManagerError> {
        Self::transition(
            store,
            device_id,
            &[PairingState::Paired],
            PairingState::Unpaired,
            at,
        )
    }

    fn transition(
        store: &mut StateStore,
        device_id: &str,
        allowed_from: &[PairingState],
        next: PairingState,
        at: &str,
    ) -> Result<(), DeviceManagerError> {
        let device = store
            .device_by_id(device_id)?
            .ok_or_else(|| StoreError::DeviceNotFound {
                device_id: device_id.to_owned(),
            })?;
        let current = PairingState::parse(&device.pairing_state).ok_or_else(|| {
            DeviceManagerError::InvalidPairingTransition {
                from: device.pairing_state.clone(),
                to: next.as_str().to_owned(),
            }
        })?;
        if !allowed_from.contains(&current) {
            return Err(DeviceManagerError::InvalidPairingTransition {
                from: current.as_str().to_owned(),
                to: next.as_str().to_owned(),
            });
        }
        store.transition_device_pairing(device_id, current.as_str(), next.as_str(), at)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(value: &str) -> DeviceIdentity {
        DeviceIdentity::from_transport_identifier(value).unwrap()
    }

    #[test]
    fn identity_is_stable_trimmed_and_distinct() {
        assert_eq!(
            identity(" serial-123 ").digest(),
            identity("serial-123").digest()
        );
        assert_ne!(
            identity("serial-123").digest(),
            identity("serial-124").digest()
        );
        assert_eq!(identity("serial-123").digest().len(), 64);
    }

    #[test]
    fn rejects_invalid_identifiers() {
        assert!(DeviceIdentity::from_transport_identifier(" ").is_err());
        assert!(DeviceIdentity::from_transport_identifier(&"x".repeat(513)).is_err());
        assert!(DeviceIdentity::from_transport_identifier("serial\n123").is_err());
    }

    #[test]
    fn registration_is_idempotent_and_preserves_pairing_state() {
        let mut store = StateStore::in_memory().unwrap();
        let identity = identity("serial-123");
        let first = DeviceManager::register(&mut store, &identity, Some("iPhone"), "t1").unwrap();
        DeviceManager::confirm_paired(&mut store, &first.id, "t2").unwrap();
        let second =
            DeviceManager::register(&mut store, &identity, Some("iPhone renamed"), "t3").unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.display_name.as_deref(), Some("iPhone renamed"));
        assert_eq!(second.pairing_state, "paired");
        assert_eq!(second.last_seen_at.as_deref(), Some("t3"));
        assert!(!second.hardware_identifier_hash.contains("serial-123"));
    }

    #[test]
    fn native_identifiers_are_scoped_to_each_device() {
        let mut store = StateStore::in_memory().unwrap();
        let first = DeviceManager::register(&mut store, &identity("serial-1"), None, "t1").unwrap();
        let second =
            DeviceManager::register(&mut store, &identity("serial-2"), None, "t1").unwrap();
        store
            .map_device_entity(&first.id, "track", "track-a", "apple-42", "t2")
            .unwrap();
        store
            .map_device_entity(&second.id, "track", "track-b", "apple-42", "t2")
            .unwrap();
        assert_eq!(
            store
                .device_native_id(&first.id, "track", "track-a")
                .unwrap()
                .as_deref(),
            Some("apple-42")
        );
        assert_eq!(
            store
                .device_native_id(&second.id, "track", "track-b")
                .unwrap()
                .as_deref(),
            Some("apple-42")
        );
        assert!(
            store
                .map_device_entity(&first.id, "track", "track-b", "apple-42", "t3")
                .is_err()
        );
    }

    #[test]
    fn pairing_requires_verified_and_ordered_transitions() {
        let mut store = StateStore::in_memory().unwrap();
        let device =
            DeviceManager::register(&mut store, &identity("serial-123"), None, "t1").unwrap();
        assert!(DeviceManager::confirm_unpaired(&mut store, &device.id, "t2").is_err());
        DeviceManager::confirm_paired(&mut store, &device.id, "t3").unwrap();
        assert!(DeviceManager::record_pairing_error(&mut store, &device.id, "t4").is_err());
        DeviceManager::confirm_unpaired(&mut store, &device.id, "t5").unwrap();
        DeviceManager::record_pairing_error(&mut store, &device.id, "t6").unwrap();
        assert_eq!(
            store
                .device_by_id(&device.id)
                .unwrap()
                .unwrap()
                .pairing_state,
            "error"
        );
    }
}
