# mpegts-kit

A standalone ForgeSworn library for bounded, sans-IO MPEG-TS demuxing and
zero-allocation 188-byte packet writing. MIT © 2026 TheCryptoDonkey.

The crate uses `#![no_std]`, `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`
and has zero third-party dependencies, including build and test dependencies.
Its default `alloc` feature enables the stateful push [`Demuxer`]. Disable default
features for zero-allocation stack-buffered packet parsing and 188-byte writing.

## Using the source release

With Rust 1.94 or later, add the crates.io dependency or the tagged source:

```toml
[dependencies]
mpegts-kit = "0.1"
# Or pin the tagged source release directly:
# mpegts-kit = { git = "https://github.com/forgesworn/mpegts-kit.git", tag = "v0.1.1" }
```

## Capabilities

- **Transport packets & PCR:** zero-copy 188-byte packet parsing (`Packet::parse`),
  direct 188-byte writers (`write_null_packet`, `write_pcr`, `write_pat`,
  `write_pmt`, `write_pes_start`, `write_pes_continuation`) setting H.222.0 PCR
  reserved bits (`0x7e`), plus 33-bit 90 kHz timestamp unwrapping.
- **PSI:** bounded zero-copy PAT and PMT section parsing with ISO/IEC 13818-1
  CRC-32/MPEG-2 checks and `StreamType` classification across H.264 (`0x1b`),
  HEVC (`0x24`), ADTS AAC (`0x0f`), LATM AAC (`0x11`), MPEG-1/2/4 video,
  Opus (`0x06` + `Opus` registration) and AV1 (`AV01` registration).
- **PES:** zero-copy PES header parser and writer preserving raw
  `header_data_length` stuffing accounting for exact bounded payload extents.
- **Push demuxer (`alloc`):** `Demuxer` with sync recovery (`0x47`), multi-packet
  PAT/PMT assembly, per-PID continuity checks, exact duplicate retransmission
  suppression, bounded single-PES (`8 MiB`) and aggregate (`16 MiB`) caps,
  reusable PES assembly buffers, and explicit clean-close audio tail handling.

## Verification

```sh
cargo fmt --all --check
cargo clippy --offline --locked --all-targets -- -D warnings
cargo clippy --offline --locked --all-targets --no-default-features -- -D warnings
cargo test --offline --locked --release
cargo test --offline --locked --no-default-features
cargo run --offline --locked --no-default-features --example mux
python3 scripts/check-targets.py --installed
```
