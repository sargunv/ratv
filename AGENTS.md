# ratv

Modular, pure-Rust Apple TV protocol workspace (tvOS 15–26+) implementing OPACK,
HAP pairing/encryption, Companion Link + RTI keyboard, Media Remote Protocol
(MRP), AirPlay 2 MRP tunneling, and mDNS discovery.

## Project map

- `crates/ratv/` — Umbrella crate: zero-dependency mDNS discovery
  (`_companion-link._tcp`, `_airplay._tcp`) and feature-gated re-exports of all
  protocol crates.
- `crates/ratv-opack/` — Pure synchronous Apple OPACK binary object encoder and
  decoder.
- `crates/ratv-hap/` — HomeKit Accessory Protocol (HAP) TLV8 codec, SRP-6a
  Pair-Setup, X25519/Ed25519 Pair-Verify, `pyatv`-compatible credentials, and
  ChaCha20-Poly1305 encrypted transport.
- `crates/ratv-companion/` — Companion Link (`_companion-link._tcp`) pairing,
  client, HID buttons, touch/swipe, Siri audio, apps, Up Next, profiles, system
  controls, and Remote Text Input (`rti` / `NSKeyedArchiver`) codec.
- `crates/ratv-mrp/` — Pure synchronous zero-protoc Media Remote Protocol (MRP)
  Protobuf codec, command builders, artwork parser, and `NowPlayingTracker`.
- `crates/ratv-airplay/` — AirPlay 2 (`_airplay._tcp`) RTSP session,
  EventChannel, DataStreamChannel MRP tunnel, `/feedback` keepalive, pairing,
  and live `AirPlayMrpClient`.
- `crates/ratv-cli/` — `ratv` binary: scripting CLI (scan, pair, buttons, text,
  apps, playback, volume, power, `watch`, `batch`) with documented exit codes
  and `--json` output.

## Dev tool commands

- `mise install` — Install pinned Rust, hk, dprint, jactionlint, shellcheck, and
  git hooks.
- `mise run check` — Run all `hk` checks (`dprint`, `cargo-clippy`,
  `jactionlint`).
- `mise run fix` — Auto-fix formatting and lint issues.
- `mise run test` — Run the full workspace test suite (`--all-features`).
- `mise run doc` — Build rustdoc with `-D warnings`.

## Project invariants

- `unsafe_code = "forbid"` across the entire workspace.
- Never expose `anyhow` in public APIs; every crate uses typed `thiserror`
  errors.
- Pure codec crates (`ratv-opack`, `ratv-mrp`) must stay synchronous with zero
  `tokio` or networking dependencies.
- Never commit personal home details (Apple TV credentials, LAN IPs, device IDs,
  or names).
