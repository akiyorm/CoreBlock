---
name: rust-auditor-debugger
description: Diagnose CoreBlock Rust backend regressions, hangs, and mismatches between reported and effective behavior. Use for a concrete symptom or an audit of a named code path.
---

# CoreBlock Rust diagnosis

## Trace the first broken guarantee

For “the service is running but a domain loads,” distinguish SCM status, listener readiness, and the decision for that host. Follow the relevant path:

- **Data flow.** Trace one input through normalization, policy lookup, side effect, and reply. Follow early returns and fallbacks. Identify the first divergence from the caller's expectation.
- **Atomicity.** For rule changes, compare the signed config on disk, the active `DomainSet`, and the IPC acknowledgement. Check what a failed save, retry, or restart exposes. Publish the matcher from the same successfully persisted candidate.
- **Concurrency and lifecycle.** For a hang, identify the guard owner, waiter, and wake-up event. Check whether shutdown actually unblocks pending I/O before joining workers. If a guard is released for slow work, revalidate mutable assumptions before committing.
- **Protocol and input.** At HTTP CONNECT, TLS ClientHello, and named-pipe boundaries, derive framing from the protocol. Handle partial reads and trailing bytes. Bound lengths before allocation and indexing, and apply an overall read deadline. Compare the authority checked by policy with the destination actually dialed.

## Shape the Rust fix

- **Types.** Reuse existing domain types. When repeated confusion causes a bug, use a validated newtype for a normalized host or an enum for lock transitions. Preserve signed config and IPC representations when changing internal types.
- **Ownership.** Borrow read-only inputs as `&str`, `&[u8]`, or `&Path`. Move owned values into workers when possible. Clone the needed field or an `Arc` when independent ownership lets a lock go early. Trace a whole-`Config` clone on the per-connection path before retaining it.
- **Errors.** Where core callers recover differently, model those cases with an error enum. Consider `thiserror` when its derives simplify the type. Preserve underlying I/O errors through `source` and propagate with `?`. Map variants to compatible IPC replies at the service boundary. Distinguish a missing config from an invalid signature before selecting recovery.

Check the suspected cause against caller guards and recovery paths. Report the trigger, current file and line, and observable effect. Mark runtime assumptions in source-only audits. When a fix and execution are in scope, verify the original symptom and its nearest failure or retry case through the normal entry point.
