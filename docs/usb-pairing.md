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

The server creates a stable UUID at `OPENTUNES_DATA_DIR/host-id` on first
startup and reuses it for every device. Persist the entire data directory across
container recreation. Do not delete or regenerate this file while paired phones
are expected to retain trust. The host name is descriptive Lockdown metadata.

## Pairing flow

1. The client submits the UDID of one explicitly selected phone to
   `POST /api/devices/pair`.
2. OpenTunes confirms that usbmuxd currently reports that device over USB.
3. OpenTunes obtains the usbmuxd SystemBUID and connects to Lockdown.
4. Lockdown `pair_once` requests trust. A pending trust dialog is returned as
   `trust_required`; the user must unlock the phone and accept the prompt, then
   retry.
5. OpenTunes starts a TLS session with the returned pairing credentials.
6. Only after that verification succeeds does OpenTunes serialize the record
   and call usbmuxd `SavePairRecord`.
7. The API creates/updates the device row and transitions it to `paired`.

A denied prompt, passcode-protected device, failed TLS session, or failed
usbmuxd save never produces a successful pairing result or a new paired row.

## HTTP API

- `GET /health`: process health.
- `GET /api/devices`: registered device records; no raw UDID or pairing data.
- `POST /api/devices/pair`: JSON body `{"udid":"<explicit-device-udid>"}`.
  Success returns the OpenTunes device UUID and `pairing_state: paired`.
  Expected user-action errors include `trust_required`, `pairing_denied`,
  and `passcode_required`.

The server defaults to `127.0.0.1:8787`. Do not expose it directly to an
untrusted network. Configure an authenticated reverse proxy before setting
`OPENTUNES_BIND` to a non-loopback address.

## Data and deployment

- `OPENTUNES_DATA_DIR` defaults to `./data` and stores the SQLite database
  plus the stable `host-id` file.
- `OPENTUNES_BIND` defaults to `127.0.0.1:8787`.
- The server needs access to the host usbmuxd socket for USB pairing.
- Rustunes reads pairing records from `/var/lib/lockdown` on Linux. A later
  deployment change must expose that directory read-only to the Rustunes
  process for Wi-Fi, without copying its contents into SQLite or logs.

## Limitations

- Pairing requires a physical USB connection and explicit user approval on the
  iPhone. No silent trust or remote pairing is attempted.
- The API requires the caller to provide the selected UDID; automatic USB
  discovery/listing is not implemented yet.
- No physical iPhone test has been run in CI. Automated tests cover host-ID
  persistence and invalid configuration; transport and Lockdown behavior
  require an integration test with a real device.
- This server API does not yet trigger music synchronization.
