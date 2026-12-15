**English** | [简体中文](self-hosting.md)

# Self-hosting the rendezvous server and relay

The app uses `wss://p2pcli.aiqji.cn` by default, so self-hosting is optional. To use your own, change it under Settings → Network.

## All-in-one Rendezvous + Embedded Relay (Recommended)

`p2pcli-server` now embeds [`iroh-relay`](https://github.com/n0-computer/iroh) in the same binary. Pass `--with-relay` on a Linux VPS to run both rendezvous and your private encrypted relay in **one process and one command**, automatically producing:
- A persistent high-entropy **Bearer Token** stored with `0600` permissions (rejecting unauthorized traffic; configurable max connections via `--relay-max-conns` and per-client rate limit via `--relay-rate-limit-mbps`);
- A one-click share link `p2pcli://relay?...` plus a compact terminal QR code (import by pasting anywhere on desktop or via QR import/export in Settings → Relay);
- **Automatic remote screen unlock** whenever traffic flows over your self-hosted or friend-shared relay (with `allow_screen` enabled, adapting bitrate and preferring H.265; official public relays remain terminal-only fallback).

### One-command install (Linux + systemd, x86_64 / aarch64)

```sh
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh | sudo bash -s -- --with-relay
```

The installer ships a **dual no-domain TLS strategy**:
1. **Option A — No-domain ACME (`sslip.io` / `nip.io`)**: If port 443 is free on your public IPv4 server, `--relay-mode auto` (or `sslip` / `nip`) maps `<ip-dashes>.sslip.io` and provisions a trusted Let's Encrypt certificate automatically.
2. **Option B — Pure-IP self-signed + SHA-256 certificate pinning**: If no domain is supplied and port 443 is busy or restricted, it falls back (`--relay-mode self-signed`) to TCP `8443` + UDP `7842` with a persisted IP-SAN certificate and puts the leaf DER SHA-256 fingerprint into `p2pcli://relay?...&fp=...`. Clients verify this exact host fingerprint strictly via a custom `ServerCertVerifier` while keeping normal WebPKI verification for every other host.
3. **Custom domain**: Pass `--relay-mode domain --relay-domain relay.example.com`.

You can also trigger this flow directly from Settings → Relay → **Deploy Self-Hosted Relay** via the built-in SSH wizard on desktop.

### Direct CLI examples

```sh
# 1. Pure-IP self-signed with fingerprint pinning (open UDP 7788, TCP 8443, UDP 7842)
p2pcli-server --data-dir /var/lib/p2pcli --port 7788 --public-ip <public-ip> --with-relay

# 2. Custom domain or <ip-dashes>.sslip.io + Let's Encrypt (open TCP 80/443, UDP 7788/7842)
p2pcli-server --data-dir /var/lib/p2pcli --port 7788 --public-ip <public-ip> \
  --with-relay --relay-domain relay.example.com --relay-acme-email you@example.com
```

### Docker Compose

See [Dockerfile](../../crates/server/Dockerfile) and [docker-compose.yml](../../crates/server/docker-compose.yml):

```sh
PUBLIC_IP=<your-public-ip> docker compose -f crates/server/docker-compose.yml up -d
docker compose -f crates/server/docker-compose.yml logs -f
```

Startup logs print `RELAY_SHARE_LINK=p2pcli://relay?...` and a terminal QR code ready to paste or scan.

---

## Rendezvous server notes

The rendezvous server only issues device codes, exchanges addresses, and forwards the IPv6 packet-send notice. Terminal data does not pass through it. Clients detect the transport from the address format:

| Form | Channel | Use |
| --- | --- | --- |
| `pubkey@ip:port` or `pubkey@host:port` | UDP (iroh, encrypted, authenticated server identity) | Self-hosted VPS |
| `wss://host` | WebSocket (TLS) | HTTP-only platforms such as Cloudflare Workers |

- `--ws-port` serves plain WebSocket for reverse proxies (Caddy/nginx) or CDNs.
- For serverless Cloudflare Workers deployment of rendezvous only, see [cloudflare/README.md](../cloudflare/README.md).
- Device map (desktop home page): the rendezvous server looks up the city of each device from its public IP with the [ip2region](https://github.com/lionsoul2014/ip2region) database. Put `ip2region_v4.xdb` (and optionally `ip2region_v6.xdb`) next to the executable or in the data directory, or point `--geoip-dir` at a directory; the one-line installer downloads them for you. Without them devices simply have no location; nothing else is affected. City coordinates come from [GeoNames](https://www.geonames.org) (CC-BY 4.0); see `crates/server/geo/gen_coords.py`.
- Desktop and CLI also accept `P2PCLI_RELAY` with comma-separated URLs or `p2pcli://relay?...` links.

---

## Temporary Browser Rescue Hosting (`/rescue/`)

To let emergency helpers connect from any modern browser without installing P2PCLI, `p2pcli-server` acts as both a **zero-plaintext blind relay** and an optional static host for the standalone rescue web bundle:

- Build the standalone WebCodecs + WebCrypto viewer bundle:
  ```sh
  pnpm build:rescue   # outputs app/dist-rescue/ (zero Tauri, zero Monaco, zero localStorage)
  ```
- Host it directly from `p2pcli-server`:
  - Place `app/dist-rescue/` alongside the server executable as `rescue-web/`, or pass `--rescue-web-dir /path/to/dist-rescue`;
  - Optionally expose a dedicated TLS HTTPS + WebSocket listener with `--rescue-https-port <port>`, or terminate TLS behind Caddy/Nginx;
  - Optionally cap active rescue rooms with `--rescue-max-rooms <N>` (default 32) and max passcode TTL with `--rescue-max-ttl <secs>` (default/max 600s);
  - Endpoints: `GET /v1/rescue/health` and `GET /rescue/`.
- **Standalone static deployment**: Because all crypto runs in browser WebCrypto using ephemeral P-256 + AES-256-GCM keys and the passcode is passed strictly via `#code=` URL fragment, you may also deploy `app/dist-rescue/` to GitHub Pages, Cloudflare Pages, or Nginx and point it at your self-hosted `p2pcli-server` `https://` / `wss://` URL.
