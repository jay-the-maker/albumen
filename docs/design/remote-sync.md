# Remote Sync: Tailscale, VPN, and Opt-in Cellular

## Goal
Let a paired iPhone keep browsing and backing up to its Albumen library computer away from home Wi-Fi, over any private network or VPN the user runs (such as Tailscale or WireGuard) and, when the user opts in, over cellular.

## First-Principles Architecture
- **No new servers, no accounts, no relay, no port forwarding.** Reachability off-LAN comes from the user's own private network/VPN. Albumen's library server already listens on all interfaces and authenticates every paired-device request with a per-device SHA-256-hashed Bearer token.
- **Dual-stack listener (`mcp/src/lan.rs`).** When serving non-loopback, `albumen-mcp --serve-lan` binds a dual-stack IPv6 socket (`[::]:<port>` with `IPV6_V6ONLY = 0`), falling back to IPv4 `0.0.0.0:<port>` if IPv6 is unavailable. Admin routes (`/v1/admin/*`) remain loopback-only; paired-device auth is unchanged.
- **Fresh reachable endpoints (`mcp/src/lan.rs`).** On every `POST /v1/pair` and `GET /v1/library`, the server includes an `endpoints` array of its current reachable URLs:
  - Every `IFF_UP` non-loopback IPv4 address (excluding unspecified, link-local, multicast, broadcast; explicitly including RFC1918 LAN and `100.64.0.0/10` CGNAT/Tailscale addresses).
  - Every `IFF_UP` non-loopback IPv6 address (excluding unspecified, link-local, multicast, IPv4-mapped), formatted as `http://[<ipv6>]:<port>`.
  - OS-discoverable hostnames combining `gethostname` with DNS `search` domains from `/etc/resolv.conf` (such as Tailscale MagicDNS `<host>.<tailnet>.ts.net`), without requiring any extra tools or installs.
  - When `ALBUMEN_LAN_ADVERTISE` or `Advertise::Only` is set, only those explicit addresses are advertised.
- **Endpoint book (`mobile/macos/Shared/RemoteSync.swift`).** The phone persists `endpoint-book.json` in Albumen's own data folder, keyed by the paired `host_id`, storing:
  - `discovered` URLs learned from pairing, `/v1/library`, and verified Bonjour records.
  - `manual` URLs entered by the user (normalizing missing scheme to `http://` and missing port to the paired port).
  - `last_working` URL from the most recent verified contact.
- **Happy-eyeballs racing with strict identity pinning (`EndpointResolver`).** On reconnect or network change, the phone orders candidates (Bonjour LAN first, then last-working/current, then manual, then discovered LAN -> CGNAT/VPN -> other IPv4 -> IPv6 -> hostnames) and races probes with a short stagger. A candidate is accepted **only** if `GET /v1/library` returns HTTP 200 with `host_id == savedHostID`. An address that answers with a different or missing `host_id` is rejected.
- **Cellular and Low Data Mode policy (`BackupNetworkPolicy`).**
  - Explicit setting **Back up over cellular** in Devices & Roles, **OFF by default**.
  - VPN over cellular (where `NWPath` reports cellular or non-Wi-Fi/non-wired `isExpensive`) counts as cellular.
  - Automatic backups honor iOS Low Data Mode (`path.isConstrained`) and set `allowsCellularAccess`, `allowsExpensiveNetworkAccess`, and `allowsConstrainedNetworkAccess` on every backup `URLRequest`.
  - Calm status text explains why backup is waiting (e.g. `Waiting for Wi-Fi — cellular backup is off.` or `Waiting — Low Data Mode is on.`) with no nags.
- **Resumable across network switches.** Background `URLSession` uploads, `PhoneBackupInflightStore`, `PhoneBackupCompletedStore`, retry backoff, and server-side SHA-256 verification remain intact. Network changes trigger endpoint re-resolution and resume queued uploads automatically.

## Requirements Check (R1–R10 & Devices & Roles)
- **R1 (0 originals/metadata lost):** Originals are still exported to temp scratch, uploaded to `/v1/originals`, and marked backed up only after the server returns the matching SHA-256. Network switches never drop or falsely complete an upload.
- **R2 (0 writes into users' photo folders):** `endpoint-book.json` and `allow_cellular` (`phone-backup.json`) live exclusively in Albumen's own data folder. Archive copies still go only through `ingest/src/dest.rs` (`scripts/check-dest-writes.py`).
- **R3 (100% of copies fingerprint-verified):** Remote uploads use the exact same `/v1/originals` and `/v1/originals/check` SHA-256 verification path as LAN uploads.
- **R4 (scale):** Endpoint book is bounded (<= 48 URLs); candidate probes are bounded in concurrency (<= 4) and timeout (3 s); `/v1/library` adds only a few hundred bytes.
- **R5 (viewers browse only from thumbnails/sidecars):** Remote browsing uses the same thumbnail and preview endpoints; the phone never builds thumbnails from originals.
- **R6 (iPhone grid >= 75% screen):** Photo grid layout is unchanged; all new controls live inside the Devices & Roles sheet.
- **R7 (no accounts, no nags, sane defaults):** No accounts, no cloud relay, no nags; cellular backup defaults to OFF.
- **R8 (self-healing):** Every successful contact refreshes the endpoint book from `/v1/library`; network transitions automatically re-resolve and resume.
- **R9 (general case):** Works with any VPN/mesh or routable private IP; no hardcoded hostnames, IPs, tailnet names, or device names/serials anywhere in code or tests.
- **R10 (latency):** Staggered happy-eyeballs racing prefers fast LAN/Bonjour first while falling back to remembered VPN addresses within a few hundred milliseconds.
- **Devices & Roles rule:** Endpoint discovery, reconnect, and cellular settings never modify any device's roles.
