---
name: coreblock-architect
description: Guide Rust changes and reviews in CoreBlock. Use for crate boundaries, public contracts, or changes spanning the service, proxy, persistence, and UI. Route to a specialist when its subsystem drives the change.
---

# CoreBlock architecture

CoreBlock is a Windows self-control app. Its loopback proxy blocks selected domains and their subdomains in managed browsers. The lock delays weakening the rules. Prioritize backend correctness and recoverability, then UI behavior that exposes those guarantees accurately.

- Keep `crates/coreblock-core` free of Win32 dependencies. It owns domain matching, signed configuration, lock data, IPC contracts, and blockpage rendering. Keep SCM, Registry, named pipes, TCP forwarding, TLS inspection, and Win32 UI in `crates/coreblock`.
- Keep the product identity `CoreBlock`, version `1.0.0` (`v1.0.0` in display text), default proxy `127.0.0.1:18888`, and pipe `\\.\pipe\CoreBlock.v1`. Preserve existing signed configuration and JSON command compatibility unless the task explicitly calls for a change. Product UI and blockpage copy use `en-US`.
- Canonicalize domain rules and inspected names consistently. Match by label boundary, compare IP literals by address, and reject public suffixes and loopback targets on rule entry. Inspect only cleartext destination metadata. Keep TLS termination and certificate injection out of CoreBlock.

## Work the smallest affected path

Trace the entry point, owner of state, and externally visible result. Read the target files and their direct callers first. Reuse the existing Rust types, protocol fields, and dependencies where they fit. Make the smallest diff that covers success, failure, and retry without unrelated UI or repository work.

- SCM, Registry, pipe privileges, or Win32 dispatch → `win32-systems-auditor`.
- HTTP, CONNECT, SNI, or SOCKS5 → `network-protocol-inspector`.
- Signed storage, lock transitions, shared state, or stale responses → `concurrency-state-reviewer`.
- Complex Rust ownership, lifetime, or `Send`/`Sync` errors → `rust-skills`.

Load only the specialists relevant to the active change. Use applicable repository checks for Rust changes and honor the requested verification scope. Report observable results and any unverified assumptions.
