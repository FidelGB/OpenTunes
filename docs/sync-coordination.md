# Synchronization coordination

OpenTunes coordinates one synchronization request across three durable boundaries:

1. The active OpenTunes catalog generation identifies the completed library scan.
2. The OpenTunes state store records the requested device, catalog revision, idempotency key, and aggregate operation.
3. The pinned rustunes engine owns device-side planning, native operation journaling, ownership checks, read-back verification, and recovery.

## Job lifecycle

A tracked synchronization is serialized by the process-wide device-writer lease.

```text
validate source root and active catalog generation
  -> persist sync job (planning) and aggregate operation (prepared)
  -> persist job and operation as running/started
  -> call rustunes typed engine
  -> persist rustunes outcome and evidence
```

The Started transition is committed before calling rustunes. A failed call leaves the rustunes journal untouched; the next rustunes run is responsible for settling any uncertain device session before planning new work.

## HTTP preview API

The server exposes `POST /api/sync/preview`. The request contains the registered
`device_id`, the transient USB `udid`, and a caller-generated
`idempotency_key`. The UDID is used only to hash-match the already paired
device record and configure the USB transport; it is not persisted or returned.

The endpoint is deliberately limited to a non-destructive preflight:
rustunes receives `dry_run=true` and `add_only=true`. It may read the phone's
music state to build a plan, but it does not send, remove, or modify tracks.
There is no execution endpoint in this milestone. A later write endpoint must
require a separate explicit confirmation and preserve rustunes' ownership and
recovery checks.

Per-device rustunes state and process locks are stored below
`OPENTUNES_DATA_DIR` with private directory permissions. The database mutex is
released while rustunes communicates with the device; the global writer lease
remains held for the complete operation. The endpoint requires a paired USB
device and an active complete catalog generation.

Example request:

```http
POST /api/sync/preview
Content-Type: application/json

{
  "device_id": "registered-device-uuid",
  "udid": "transient-usb-device-identifier",
  "idempotency_key": "preview-2026-01"
}
```

The response reports the durable job and operation IDs, catalog revision,
preflight/blocked outcome, and skipped-source details. It never reports a
successful device synchronization because this endpoint is dry-run only.

## Outcomes

| rustunes outcome | OpenTunes job | Aggregate operation |
| --- | --- | --- |
| Completed | completed | verified |
| Preflight | completed | skipped |
| Blocked | blocked | skipped |
| Error | failed | failed |

The operation evidence records the rustunes run, plan and journal paths, verification counters, skipped sources, removal count, and whether the catalog generation remained active during the run. The HTTP preview endpoint returns a safe subset and does not expose private state paths.

## Safety boundaries

- The request source path must exactly match the catalog root key, and the referenced generation must still be the active complete generation when the job is created.
- A duplicate idempotency key is rejected rather than silently running the same request twice.
- Only one device writer may run at a time in this process.
- OpenTunes does not write to source media or the private iPhone Music database.
- A mirror request may be destructive; the operation is marked destructive unless the request is add-only. rustunes' own ownership journal and confirmation policy remain authoritative for individual removals.
- OpenTunes currently stores one aggregate `rustunes_sync` operation per job. The individual track decisions and native attempts are owned by rustunes' plan and journal. OpenTunes does not claim per-track verification from an aggregate result.

Catalog revision is the scan-generation UUID stored in OpenTunes. It is checked before job creation and checked again after rustunes returns; if the active generation changed mid-run, the evidence reports that fact rather than relabeling the device result as a sync of the newer catalog.\n\nThis coordinator is an application boundary, not a replacement for rustunes' protocol, journal, or recovery engine.
