# P2PCLI Patch

Source: crates.io `noq-proto` 1.4.0.
Archive SHA-256: `c01a35be3ed37558c8db69554419f24eff8a63599b54f711bbe3863ec727c47d`.
Distributed under the upstream licenses (MIT OR Apache-2.0; see `LICENSE-*`).

Local changes, both only reachable with `ack_frequency_config` set
(`crates/core/src/quic.rs` sets it for faster ACKs on lossy cross-border links):

- `Connection::poll_transmit` no longer panics with `one path exists` when the path map is
  empty. The remote may abandon our last path, and that path can be discarded before the
  `NoAvailablePath` grace timer fires. Upstream: n0-computer/noq#807, fix proposed in
  n0-computer/noq#844.
- An ACK_FREQUENCY frame waits for a packet with room for it. A later datagram of a GSO batch
  can be too small, which panicked with `advance out of bounds`. Change taken from
  n0-computer/noq#957.

Each has a regression test: `ack_frequency_with_empty_path_map` and
`ack_frequency_fits_into_small_gso_datagram`. Run `cargo test --release --lib` in this directory.

Why vendored: such a panic poisons the connection lock, the next `Drop` panics on it, and the
whole process aborts. noq-proto 1.7.0 still has both. Remove this patch once iroh uses a
noq-proto release with the two fixes.
