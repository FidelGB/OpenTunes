# USB pairing

## Scope

The USB pairing backend uses the same pinned `idevice` library as Rustunes.
It discovers one explicitly selected device through `usbmuxd`, requests the
Lockdown pairing handshake, validates the returned credentials by establishing
a TLS session, and only then asks `usbmuxd` to persist the pairing record.

The implementation does not implement a second usbmuxd or Lockdown protocol.
It does not write the pairing record, certificates, private keys, or escrow bag
to OpenTunes SQLite. The public result contains only the UDID, optional device
name, and host identity.

## Host identity

`UsbPairingConfig.host_id` must be a UUID that is stable for the lifetime of
this OpenTunes installation and shared across all devices paired by it. The
caller is responsible for creating it once and persisting it in durable
application configuration. Do not generate a new UUID for every pairing
attempt or every phone.

The host name is optional and is sent as descriptive Lockdown metadata.

## Pairing flow

1. The caller selects a device by UDID; automatic selection is deliberately not
   performed by this API.
2. OpenTunes confirms that usbmuxd currently reports that device over USB.
3. OpenTunes obtains the usbmuxd SystemBUID and connects to Lockdown.
4. Lockdown `pair_once` requests trust. A pending trust dialog is returned as
   `TrustRequired`; the user must unlock the phone and accept the prompt, then
   retry.
5. OpenTunes starts a TLS session with the returned pairing credentials.
6. Only after that verification succeeds does OpenTunes serialize the record
   and call usbmuxd `SavePairRecord`.
7. The caller may then register the device and transition its durable state to
   `paired`.

A denied prompt, passcode-protected device, failed TLS session, or failed
usbmuxd save never produces a successful pairing result. The caller must not
mark the device paired for any of those outcomes.

## Wi-Fi and Docker

Rustunes already implements Bonjour/mDNS discovery and Wi-Fi Lockdown
connections. It reads the pairing record from `/var/lib/lockdown` on Linux.
When OpenTunes is deployed in Docker, the deployment must expose the host
usbmuxd socket for USB pairing and make the host pairing-record directory
available read-only to the Rustunes process for Wi-Fi. The host directory
remains managed by usbmuxd; OpenTunes must not copy those secrets into its
database or application logs.

The deployment wiring and Bonjour network mode are separate work and are not
implemented by this module.

## Limitations

- Pairing requires a physical USB connection and explicit user approval on the
  iPhone. No silent trust or remote pairing is attempted.
- This backend is not yet wired into the server/API lifecycle.
- No physical iPhone test has been run in CI. Automated tests cover host-ID
  validation; transport and Lockdown behavior require an integration test with
  a real device.
- The `idevice` crate is pre-1.0 and documents its API as evolving. OpenTunes
  pins version `0.1.68` and keeps it behind the device-manager boundary.
