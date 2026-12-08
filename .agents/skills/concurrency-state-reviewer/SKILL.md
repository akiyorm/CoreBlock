---
name: concurrency-state-reviewer
description: Implement or review persistent and shared state in CoreBlock Rust. Use for configuration writes, HMAC recovery, lock timing, concurrent service instances, shutdown, or out-of-order UI results.
---

# CoreBlock state and concurrency

Start with `crates/coreblock-core/src/config.rs` and follow the affected path through `crates/coreblock/src/app.rs`, `service.rs`, or `ui.rs`. Identify the disk and memory owners before changing either.

- **Single writer.** Serialize writers across processes for the same data directory before loading writable state or creating the signing key. Cover service, console, and offline mutation paths. Use a defined lock order within a process. Keep network waits and costly hashing outside broad shared locks where possible, then recheck the relevant state before committing.
- **Commit and publish.** Stage a complete candidate configuration, sign and persist it, then publish it with the domain matcher derived from that same candidate. A failed write must preserve the previous effective state and permit a consistent retry. Protect the last verified backup, distinguish first run from corruption, and make signing key errors explicit. Preserve wire fields and verify legacy signatures against their original schema before migrating.
- **Lock transitions.** Compute the first authorized unlock time as `max(now + cooldown, locked_until)` and preserve it on repeats. Make recovery consumption, cancellation and the service tick consistent with persistence. Distinguish wall-clock dates from monotonic in-process durations. Keep rule removal and lock state changes behind the same authorization rules.
- **Status ordering.** Prevent a delayed poll from replacing a newer successful mutation. Compare a state revision within a service instance or use a single ordered result path. Keep each notification sequence paired with the domain and time it describes. Persist statistics on their own schedule if they represent durable totals.

When verification is in scope, focus on failed write then retry, restart, repeated requests, and stale reads. Check the observed configuration, enforced rules and reported status together.
