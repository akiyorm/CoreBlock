---
name: win32-systems-auditor
description: Implement or review CoreBlock Rust code at Windows service, browser Registry, named-pipe permission, or Win32 message-loop boundaries. Use when readiness, privilege, rollback, or handle lifetime drives correctness.
---

# CoreBlock Windows boundaries

Start at `crates/coreblock/src/service.rs`, `policy.rs`, `ipc_server.rs`, `client.rs`, or `ui.rs`, according to the change.

- **Service readiness.** Distinguish SCM state, actual proxy bind, pipe availability, and Registry application. Keep browser redirection behind proxy readiness. Propagate startup and stop failures. Bound shutdown work and make recovery and repeated install or uninstall safe after partial completion.
- **Registry rollback.** Capture the original type and value, or confirmed absence, before the first mutation. Commit the backup before writing policies. Distinguish missing values from access and other errors. Restore with the needed rights, retain incomplete rollback data, and prevent the policy loop from undoing an explicit restore. A stored backup alone does not prove successful application.
- **LocalSystem boundary.** Authorize pipe operations according to their effects, keeping regular UI operations usable. Treat paths supplied by clients as untrusted. Read custom text under the initiating user's access or from a controlled data location with a bounded read. Keep the local IPC boundary explicit. Verify authorization at the service, where the effect happens.
- **Win32 ownership.** Give handles and allocated descriptors one clear owner and release them on every error path. Use the matching Win32 release function. Preserve the previous window procedure and tie callbacks and paint state to their window lifetime.
- **UI dispatch.** Keep pipe waits, disk access and process creation on workers. Return results through a notice or channel. Apply UI changes on the UI thread and compare state before repainting or replacing controls.

When verification is in scope, cover occupied ports, denied Registry access, partial rollback and stop during activity. Use isolated data and keep live system mutations within the requested scope.
