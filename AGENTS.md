# CoreBlock repository instructions

CoreBlock is a Rust self-control application for Windows. It blocks selected domains and their subdomains in managed browsers through a loopback proxy. The lock delays changes that weaken protection. Prioritize correct enforcement, recoverable system changes, and accurate status reporting.

## Start with the affected path

Before inspecting or changing Rust source, Cargo metadata, proxy logic, Registry policy, IPC, or Win32 UI, read `.agents/skills/coreblock-architect/SKILL.md`. Follow the entry point to the component that owns the effect. Load an additional skill from `.agents/skills/<name>/SKILL.md` when its expertise is needed:

| Task | Skill |
| --- | --- |
| Diagnose a regression, hang, or discrepancy between reported and effective behavior | `rust-auditor-debugger` |
| Review Windows service readiness, Registry rollback, pipe permissions, or Win32 resource lifetime | `win32-systems-auditor` |
| Change HTTP, CONNECT, SNI, SOCKS5, or network deadlines | `network-protocol-inspector` |
| Change signed storage, lock timing, shared state, or shutdown ordering | `concurrency-state-reviewer` |
| Resolve a difficult Rust ownership, lifetime, or `Send`/`Sync` problem | `rust-skills` |

## Product contracts

- Keep `crates/coreblock-core` platform-independent. It owns domain matching, signed configuration, lock data, crypto, IPC contracts, and blockpage rendering. Keep SCM, Registry, named pipes, proxy I/O, and Win32 UI in `crates/coreblock`.
- The locked release target is `1.0.0` in Cargo and `v1.0.0` in product text. Keep the `CoreBlock` brand and service name, `\\.\pipe\CoreBlock.v1`, `C:\ProgramData\CoreBlock`, and `C:\Program Files\CoreBlock\CoreBlock.exe`. Preserve CLI commands, newline-delimited JSON IPC fields, and compatibility with existing signed configurations. Record observed drift and address it within the requested scope.
- Normalize rule entries and inspected destinations consistently using IDNA and label boundaries. Reject public suffixes and loopback targets as rules. Bind only to loopback (`127.0.0.1:18888` by default). Preserve Auto, Direct, and SOCKS5 routing, including Auto discovery on local ports 10808–10828. Inspect CONNECT authority and cleartext ClientHello SNI only. Never terminate TLS, decrypt payloads, or install a CA.
- Keep `/__coreblock/health` and `/__coreblock/blocked` local. Escape dynamic HTML and preserve the restrictive CSP and `nosniff`. Bound custom block text to 1 MB and preserve UTF-8 and BOM-marked UTF-16 LE/BE support.
- Hash passwords of at least 12 characters with Argon2. Keep recovery codes single-use (20 characters excluding separators). Preserve HMAC-SHA256 signing with a random 32-byte key, atomic replacement, and a verified backup. A failed save must leave the effective rules consistent with the last committed configuration. Never include secrets in logs or reports.
- For an action that weakens protection, enforce `unlock_at = max(now + cooldown_minutes * 60, locked_until)`. Preserve the pending deadline on retries and allow cancellation while pending. Keep authorization at the service boundary, including for privileged file access over IPC.
- Report service readiness against the resources actually available. Redirect browsers only after the proxy is listening. Snapshot HKLM policy values, types, and confirmed absence before mutation. Preserve the 10-second enforcement cycle for managed Chromium browsers and Firefox, including their proxy, encrypted DNS, HTTP/3 or QUIC, and ECH settings. Honor `COREBLOCK_NO_POLICY=1`. Restore original values on uninstall or explicit restore and retain recovery data after a partial failure.

## Implementation and desktop use

- Keep changes local to the failing contract. Use typed states and errors when they change caller behavior. Borrow read-only inputs, bound untrusted input and blocking waits, and propagate fallible I/O without introducing panics. Keep Win32 handles under clear ownership.
- Product UI, CLI messages intended for users, and built-in blockpage text use en-US. Move blocking operations off the Win32 event loop, deliver results through a channel/notice, and update only changed controls. Preserve the 60 FPS frame budget, double-buffer custom painting, and animate only transform or opacity on the blockpage.
- Reserve primary Display 1 for the user. Run shell work headlessly and start background helpers hidden. For UI work, identify the non-primary display with `Bounds.X >= 1920`, place the window there before interaction, and confine input and captures to its actual bounds. If placement cannot be guaranteed, skip GUI interaction and record the limitation.

## Verification

Honor the requested scope. For source-only reviews, cite the current file and line, triggering condition, and effect. Identify any runtime assumption. For documentation or skill changes, verify the artifact, its paths, and any examples it introduces.

For Rust implementation changes, use the pinned Windows GNU toolchain. Run `cargo test`, `cargo build`, and `cargo build --release`. Check `cargo run -- version` and `cargo run -- --help`. Verify service/proxy behavior through the affected entry point using a temporary `COREBLOCK_DATA_DIR`, `COREBLOCK_NO_POLICY=1`, and isolated loopback traffic. Check for existing listeners and pipe instances before startup so the check exercises the intended process. Test a relevant error or retry path and record the actual results.

## Turkish completion report

At the end of each completed repository task, including reviews and documentation changes, write a brief UTF-8 Turkish report under `C:\Projects\CoreBlock\Reports\raporN.txt`. Create `Reports` if needed. In that directory, match `^rapor([0-9]+)\.txt$`, take the highest **numeric** suffix plus one, and start at `1` if none exist. Create a new file exclusively. If another writer claims the number first, recalculate and retry. Preserve all earlier reports.

Summarize the request, the actual changes or findings, affected files, and verification performed. Mention skipped checks and unresolved issues when relevant. For a review, include source locations. Keep the final response in Turkish and link the new report.
