# Phone remote: pinned phone key + Tailscale reach (plan, 2026-12-07)

Decisions (user, 2026-12-07): off-LAN via **Tailscale** only; first pass = **phase 1 + phase 3**,
Android Keystore later. Reference studied: pingdotgg/t3code (direct connection over Tailscale /
own cloudflared tunnel; one-time fragment pairing token; DPoP-bound sessions; device approval).

## Current state (verified in source)

- TLS 1.3, desktop self-signed cert pinned by the phone via `fp` in the pair link (`src/remote/tls.rs`).
- Pairing token: single use, 5 min TTL; 5 failures/IP/min (`src/remote/pairing.rs:13-15`).
- One paired phone, re-pair replaces it, revoke exists (`pairing.rs:122-160`).
- Phone auth = bearer device token, stored plain in the phone's `remote-pairing.json`; no client cert.
- Listener binds only the default-route IP (`listener.rs:262` `lan_ip()`, `gateway_controls.rs:47`);
  pair link carries that single host (`gateway_controls.rs:90`) → unreachable over Tailscale.

## Phase 0 — spec

Update `apps/zcode-gpui/REMOTE_CONTROL.md` first: trust model (mutual pin + device token),
route list, owner/event-order diagram, acceptance scenarios below.

## Phase 1 — pin the phone's key

- Phone generates a key pair + self-signed client cert at pairing (stored in app-private dir).
- `pair` message carries the client cert SHA-256; `PairedDevice` gains `client_cert_sha256`.
- Desktop `ServerConfig` requests a client cert; custom verifier accepts only the stored pin
  (any cert during the pairing handshake, then pin must match the pairing message's fingerprint).
- Device token stays as a second factor. Devices paired before this have no pin → must re-pair.
- Tests: wrong cert / no cert rejected, re-pair replaces pin, revoke clears pin, old file loads.

## Phase 3 — Tailscale reach

- Detect tailnet IPv4 (100.64.0.0/10) on local interfaces (+ MagicDNS name if available).
- Listen on LAN IP and tailnet IP; Settings › Phone "Allow on: LAN / Tailscale / both".
- Pair link: `routes=` list instead of single host (keep `host` parse for old links).
- Phone tries routes in order (last good first); a route is only a hint, the pinned desktop
  cert is the identity check.
- Tests: link round-trip with routes, old link parse, route ordering.

## Later

- Phase 2: Android Keystore non-exportable key via a rustls `SigningKey` JNI bridge.
- Phase 4: source-network allowlist, "last seen from" in Settings, desktop prompt on first
  connection from a new network.

## Acceptance

`cargo test` (apps/zcode-gpui), `bun run verify:pre-push`, real phone on mobile data with Wi-Fi
off connects over Tailscale; a copied `remote-pairing.json` on another device is rejected.
