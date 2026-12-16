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

## Outcomes

| rustunes outcome | OpenTunes job | Aggregate operation |
| --- | --- | --- |
| Completed | completed | verified |
| Preflight | completed | skipped |
| Blocked | blocked | skipped |
| Error | failed | failed |

The operation evidence records the rustunes run, plan and journal paths, verification counters, skipped sources, removal count, and whether the catalog generation remained active during the run.

## Safety boundaries

- The request source path must exactly match the catalog root key, and the referenced generation must still be the active complete generation when the job is created.
- A duplicate idempotency key is rejected rather than silently running the same request twice.
- Only one device writer may run at a time in this process.
- OpenTunes does not write to source media or the private iPhone Music database.
- A mirror request may be destructive; the operation is marked destructive unless the request is add-only. rustunes' own ownership journal and confirmation policy remain authoritative for individual removals.
- OpenTunes currently stores one aggregate `rustunes_sync` operation per job. The individual track decisions and native attempts are owned by rustunes' plan and journal. OpenTunes does not claim per-track verification from an aggregate result.

Catalog revision is the scan-generation UUID stored in OpenTunes. It is checked before job creation and checked again after rustunes returns; if the active generation changed mid-run, the evidence reports that fact rather than relabeling the device result as a sync of the newer catalog.\n\nThis coordinator is an application boundary, not a replacement for rustunes' protocol, journal, or recovery engine.
