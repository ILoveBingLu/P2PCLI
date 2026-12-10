# P2PCLI Patch

Source: crates.io `iroh` 1.4.1 (unchanged apart from the lines below).
Distributed under the upstream licenses (MIT OR Apache-2.0; see `LICENSE-*` upstream).

Local changes:

- `iroh::set_pinned_relays(urls)`: relays to keep connected besides the home relay.
  The relay actor (`src/socket/transports/relay/actor.rs`) checks the set every 5 s,
  opens an `ActiveRelayActor` for each pinned URL that is in the endpoint's relay map,
  and marks it as home (`SetHomeRelay(true)`) so it never idles out and reconnects
  with backoff. Home-relay selection, the published home URL and `home_relay_status`
  are unchanged.

Why: iroh picks a single home relay by latency and only the home relay stays
connected. A user's own relay (token-protected, often farther away than the public
n0 relays) never became home, so peers could not reach the device on it and remote
screen stayed on the public relay. Pinning keeps the device reachable on its own and
shared relays while the public relay stays home for first-time contacts.

Remove when iroh offers a way to stay connected to several relays.
