# ratv

Pure-Rust, modular Apple TV protocol library supporting modern tvOS (tvOS
15–26+).

## Crates

| Crate                                       | Description                                                                                                                                                  | Runtime                 |
| ------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------- |
| [`ratv`](./crates/ratv)                     | Umbrella crate: mDNS discovery + feature-gated re-exports of all protocol crates                                                                             | `tokio` (optional)      |
| [`ratv-opack`](./crates/ratv-opack)         | Apple OPACK binary object encoder and decoder with back-reference tables                                                                                     | Sync (no `tokio`)       |
| [`ratv-hap`](./crates/ratv-hap)             | HAP TLV8, SRP-6a Pair-Setup, X25519/Ed25519 Pair-Verify, `pyatv`-compatible credentials, ChaCha20-Poly1305 cipher & stream                                   | Sync (`tokio` optional) |
| [`ratv-companion`](./crates/ratv-companion) | Companion Link (`_companion-link._tcp`) remote HID buttons, touch/swipe, Siri voice, apps, Up Next, profiles, controls, and RTI keyboard (`NSKeyedArchiver`) | `tokio`                 |
| [`ratv-mrp`](./crates/ratv-mrp)             | Zero-protoc Media Remote Protocol (MRP) Protobuf codec, command builders, artwork parser, and `NowPlayingTracker`                                            | Sync (no `tokio`)       |
| [`ratv-airplay`](./crates/ratv-airplay)     | AirPlay 2 (`_airplay._tcp`) RTSP session, EventChannel, DataStreamChannel MRP tunnel, `/feedback` keepalive, live `NowPlaying` / artwork / volume            | `tokio`                 |
| [`ratv-cli`](./crates/ratv-cli)             | `ratv` command-line remote for scripting: scan, pair, buttons, text, apps, playback, volume, power, `watch`, `batch`                                         | `tokio`                 |

## Usage

Add the umbrella crate to pull in everything (or disable default features and
select `companion`, `airplay`, or `discovery`, or depend on an individual
protocol crate directly):

```toml
[dependencies]
ratv = "0.1"
```

Every crate forbids `unsafe` code (`unsafe_code = "forbid"`) and exposes typed
`thiserror` errors rather than `anyhow`.

## Development

Requires [mise](https://mise.jdx.dev):

```sh
mise install
mise run check
mise run test
mise run doc
```

## License

Dual-licensed under either of:

- [Apache License, Version 2.0](./LICENSE-APACHE)
- [MIT License](./LICENSE-MIT)

at your option.
