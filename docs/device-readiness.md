# Device readiness inspection

OpenTunes exposes a read-only USB inspection before any synchronization write:

`POST /api/devices/readiness`

The request identifies a registered device and supplies its transient USB UDID:

```json
{
  "device_id": "registered-device-uuid",
  "udid": "transient-usb-device-identifier"
}
```

The server hashes the supplied transport identifier and requires it to match
the registered device. The device must already be in the verified `paired`
state. The raw UDID is not persisted or returned.

The handler delegates to the pinned rustunes `Engine::check_device` through
the typed adapter. It uses the same private per-device state directory as sync
and creates a fresh private trace directory under
`OPENTUNES_DATA_DIR/readiness/<device-id>/<inspection-id>`.

The response contains the upstream readiness report:

```json
{
  "device_id": "registered-device-uuid",
  "readiness": {},
  "read_only": true
}
```

The report is intentionally passed through rather than reinterpreted by
OpenTunes. It can distinguish a ready device from conditions such as an
interrupted sync, an inconsistent catalogue, or an unclear initial state.
An inspection failure is returned as an API error; it is never treated as a
ready device.

## Safety boundary

- This endpoint reads device state and writes only its local inspection trace.
- It shares the process-wide device-writer lease with sync, so inspection cannot race a sync in this server process.
- It does not call rustunes `recover`, `sync`, `init`, or any deletion workflow.
- It does not change the OpenTunes pairing state or claim that a device is safe
  to write when inspection fails.
- A future recovery endpoint must be a separate explicit operation with its
  own durable job record and user confirmation.
- Readiness inspection has not been validated against a physical iPhone in
  this milestone.
