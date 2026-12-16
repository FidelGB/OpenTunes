# Device registration and pairing state

## Identity

A discovered transport identifier is trimmed, validated, immediately hashed with
SHA-256 and a versioned OpenTunes domain separator, then discarded. SQLite stores
only the digest, never the raw serial/UDID supplied by a transport backend.
The digest is stable across reconnects and maps to one OpenTunes device UUID.

This digest is an identity key, not an authentication credential. Pairing trust
must come from a successful host/device pairing handshake.

## Pairing lifecycle

The durable states are `unknown`, `paired`, `unpaired`, and `error`.

- Registration creates an `unknown` device and updates its last-seen timestamp.
- `confirm_paired` is only for a transport backend after verified pairing.
- `confirm_unpaired` is only after an explicit successful unpair operation.
- A connection error cannot downgrade a device already marked paired.
- State changes use compare-and-set updates to reject stale concurrent results.

The USB backend is now connected to the HTTP API. `POST /api/devices/pair`
accepts an explicitly selected `udid`; it does not auto-select a phone.
OpenTunes performs the Lockdown handshake and TLS verification first, then
persists the pairing record through usbmuxd. Only after that succeeds does it
create/update the device row and mark it `paired`. `GET /api/devices` returns
registered devices without exposing the hardware identifier or pairing secrets.

## Host identity

The server creates a UUID once in `OPENTUNES_DATA_DIR/host-id` and reuses it
for every pairing attempt and every phone. Back up this small configuration file
with the application data directory. If it is lost, existing phone trust may
need to be re-established. It contains no pairing secret.

## Per-device Apple identity

Apple persistent IDs remain scoped by `device_id` and entity kind. The same Apple
ID may exist on two phones without creating a cross-device collision. A native ID
cannot be assigned to two OpenTunes entities of the same kind on one phone.

Mappings are written only after a caller has confirmed the corresponding native
entity on that device. OpenTunes UUIDs remain the canonical catalog identity.

## Safety boundary

Pairing secrets are managed by usbmuxd and are not copied into OpenTunes SQLite.
The API binds to `127.0.0.1:8787` by default. If `OPENTUNES_BIND` is changed to
a network interface, place the API behind an authenticated reverse proxy; this
initial API does not implement application-level authentication.

This API does not initiate music synchronization or mutate device content.
Automated tests use an in-memory SQLite store and synthetic identifiers; a
physical iPhone pairing test is still required.
