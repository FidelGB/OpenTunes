//! USB pairing through the same pinned `idevice` stack used by Rustunes.
//!
//! Pairing records are persisted by the host's usbmuxd daemon. OpenTunes never
//! writes pairing secrets to SQLite or returns the record to its caller.
use idevice::{
    IdeviceError, IdeviceService,
    lockdown::LockdownClient,
    usbmuxd::{Connection, UsbmuxdAddr},
};
use thiserror::Error;
use uuid::Uuid;

/// Persistent host identity used for every device paired by this installation.
///
/// The caller must load this UUID from durable application configuration and
/// reuse it. Generating a new host ID for every pairing would create multiple
/// host identities on the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPairingConfig {
    pub host_id: String,
    pub host_name: Option<String>,
}

/// Public result; private certificates and keys are deliberately not exposed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPairingResult {
    pub udid: String,
    pub device_name: Option<String>,
    pub host_id: String,
}

#[derive(Debug, Error)]
pub enum UsbPairingError {
    #[error("host identity must be a valid UUID")]
    InvalidHostId,
    #[error("the selected device is not connected over USB")]
    DeviceNotConnectedOverUsb,
    #[error("accept the Trust This Computer prompt on the iPhone, then retry pairing")]
    TrustRequired,
    #[error("the pairing request was denied on the iPhone")]
    UserDenied,
    #[error("unlock the iPhone with its passcode before pairing")]
    PasscodeRequired,
    #[error(transparent)]
    SocketAddress(#[from] std::net::AddrParseError),
    #[error(transparent)]
    Idevice(#[from] IdeviceError),
}

/// Pair one explicitly selected USB device.
///
/// The pairing record is verified by opening a Lockdown TLS session before it
/// is handed to usbmuxd for durable storage. This function does not update the
/// OpenTunes pairing-state ledger; callers must do that only after this returns
/// successfully.
pub async fn pair_usb_device(
    udid: &str,
    config: &UsbPairingConfig,
) -> Result<UsbPairingResult, UsbPairingError> {
    let host_id = canonical_host_id(&config.host_id)?;

    let address = UsbmuxdAddr::from_env_var()?;
    let mut mux = address.connect(0).await?;
    let device = mux.get_device(udid).await?;
    if device.connection_type != Connection::Usb {
        return Err(UsbPairingError::DeviceNotConnectedOverUsb);
    }

    let provider = device.to_provider(address, "opentunes-pairing");
    let mut lockdown = LockdownClient::connect(&provider).await?;

    // Reuse a host-side record when one already exists. This is important when
    // the user paired the phone with libimobiledevice: asking the phone to pair
    // again and then saving the record can fail even though trust is valid.
    // Only the explicit "no PairRecordData" response permits a new pairing;
    // transport, parsing, and other usbmuxd errors must fail closed.
    let existing_pairing = match mux.get_pair_record(udid).await {
        Ok(pairing) => Some(pairing),
        Err(error) if is_missing_pair_record(&error) => None,
        Err(error) => return Err(error.into()),
    };

    if let Some(pairing) = existing_pairing {
        // A cached record is trusted only after it successfully establishes TLS.
        lockdown.start_session(&pairing).await?;
        let device_name = lockdown
            .get_value(Some("DeviceName"), None)
            .await
            .ok()
            .and_then(|value| value.as_string().map(str::to_owned));

        return Ok(UsbPairingResult {
            udid: device.udid,
            device_name,
            host_id: pairing.host_id,
        });
    }

    let system_buid = mux.get_buid().await?;
    let mut pairing = lockdown
        .pair_once(host_id.clone(), system_buid, config.host_name.as_deref())
        .await
        .map_err(map_pairing_error)?;

    // A successful Pair response is not enough: prove the returned credentials
    // establish a secure session before saving them to usbmuxd.
    lockdown.start_session(&pairing).await?;

    let device_name = lockdown
        .get_value(Some("DeviceName"), None)
        .await
        .ok()
        .and_then(|value| value.as_string().map(str::to_owned));

    pairing.udid = Some(device.udid.clone());
    let serialized = pairing.serialize()?;
    mux.save_pair_record(&device.udid, serialized).await?;

    Ok(UsbPairingResult {
        udid: device.udid,
        device_name,
        host_id,
    })
}

fn is_missing_pair_record(error: &IdeviceError) -> bool {
    matches!(
        error,
        IdeviceError::UnexpectedResponse(message)
            if message == "missing PairRecordData in pair record response"
    )
}

fn canonical_host_id(value: &str) -> Result<String, UsbPairingError> {
    Uuid::parse_str(value)
        .map(|id| id.hyphenated().to_string().to_uppercase())
        .map_err(|_| UsbPairingError::InvalidHostId)
}

fn map_pairing_error(error: IdeviceError) -> UsbPairingError {
    match error {
        IdeviceError::PairingDialogResponsePending => UsbPairingError::TrustRequired,
        IdeviceError::UserDeniedPairing => UsbPairingError::UserDenied,
        IdeviceError::PasswordProtected => UsbPairingError::PasscodeRequired,
        other => UsbPairingError::Idevice(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_missing_pair_record_allows_new_pairing() {
        assert!(is_missing_pair_record(&IdeviceError::UnexpectedResponse(
            "missing PairRecordData in pair record response".to_owned()
        )));
        assert!(!is_missing_pair_record(&IdeviceError::UnexpectedResponse(
            "failed to parse raw pairing file from bytes".to_owned()
        )));
        assert!(!is_missing_pair_record(&IdeviceError::Timeout));
    }

    #[test]
    fn host_id_is_canonicalized_and_stable() {
        let id = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        assert_eq!(
            canonical_host_id(id).unwrap(),
            "F47AC10B-58CC-4372-A567-0E02B2C3D479"
        );
    }

    #[test]
    fn rejects_non_uuid_host_ids() {
        assert!(matches!(
            canonical_host_id("not-a-uuid"),
            Err(UsbPairingError::InvalidHostId)
        ));
    }
}
