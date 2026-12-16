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

The `usb_pairing` module now performs explicit USB Lockdown pairing through
the pinned `idevice` crate, validates the resulting TLS session, and asks
`usbmuxd` to persist the pairing record. Pairing secrets are not copied into
SQLite. The backend is not yet wired into the server/API lifecycle. Bonjour/mDNS
discovery and Wi-Fi transport remain owned by Rustunes.

## Per-device Apple identity

Apple persistent IDs remain scoped by `device_id` and entity kind. The same Apple
ID may exist on two phones without creating a cross-device collision. A native ID
cannot be assigned to two OpenTunes entities of the same kind on one phone.

Mappings are written only after a caller has confirmed the corresponding native
entity on that device. OpenTunes UUIDs remain the canonical catalog identity.

## Safety boundary

These APIs do not connect to a phone, initiate sync, or mutate device content.
Tests use an in-memory SQLite store and synthetic transport identifiers only.
