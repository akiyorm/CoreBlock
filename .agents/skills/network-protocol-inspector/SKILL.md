---
name: network-protocol-inspector
description: Implement or review CoreBlock Rust HTTP proxy, CONNECT tunnel, TLS ClientHello and SNI parsing, or SOCKS5 upstream selection. Use for protocol framing, destination decisions, or network timeout behavior.
---

# CoreBlock network paths

Start with `crates/coreblock/src/proxy.rs`, `sni.rs`, or `upstream.rs`. Follow normalized host matching into `crates/coreblock-core/src/domain.rs` only when the destination decision changes.

- **HTTP.** Parse authority, path, and query before routing. Use one canonical authority for the connection, policy check, and forwarded `Host`. Reject ambiguous framing and invalid authority. Enforce header and body boundaries, strip hop-by-hop headers as required, and keep local health and block endpoints within the loopback authority.
- **CONNECT and TLS.** Check the CONNECT destination before opening the upstream connection. Preserve bytes read past the header boundary and forward accepted bytes exactly once. Treat TCP read boundaries independently of TLS record boundaries. Inspect a fragmented ClientHello within a fixed byte budget and deadline. Define behavior for missing, incomplete, malformed, or hidden SNI explicitly. Keep TLS opaque after inspection.
- **SOCKS5.** Check reply version, status and address type, and consume the entire bound address and port. Separate discovery, chosen route, and the route that actually connected. Apply the configured fallback consistently, including for manual upstream selection. Share concurrent discovery work if it becomes a bottleneck.
- **Resource limits.** Bound connection work, total time for each protocol stage, and relay idle time. Use checked byte parsing for untrusted input. Coordinate both directions of relay shutdown and preserve permitted half-closes.

When verification is in scope, use loopback fixtures for normal forwarding, blocked destinations, fragmented input, timeout, and configured fallback. Exercise both policy decisions and exact byte preservation without changing live browser settings.
