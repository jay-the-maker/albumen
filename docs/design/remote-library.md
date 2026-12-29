# Remote Library Browsing (Linux / NAS & LAN / Tailscale)

## Goal
Let the Albumen iPhone app browse any library served by `albumen-mcp --serve-lan` on a Linux/NAS computer (or any other computer) over LAN or a private VPN such as Tailscale, using only thumbnails, screen previews, and sidecars.

## Audit of What Already Exists
- **Dual-stack LAN/VPN listener (`mcp/src/lan.rs`)**: `albumen-mcp --serve-lan` binds `[::]:<port>` with `IPV6_V6ONLY = 0` (falling back to `0.0.0.0:<port>`), keeps `/v1/admin/*` loopback-only, and advertises reachable LAN, `100.64.0.0/10` (CGNAT/Tailscale), IPv6, and OS search-domain hostnames on `POST /v1/pair` and `GET /v1/library`.
- **Pairing & per-device auth (`mcp/src/lan.rs`, `mobile/macos/Shared/LanLibrary.swift`, `mobile/macos/iOS/AlbumenIOSApp.swift`)**: One-time `albumen://pair?v=1&n=...&t=...&u=...` links exchange for a per-device SHA-256-hashed Bearer token. The iPhone pairing sheet supports both QR scanning and pasting a pairing link.
- **Endpoint book & happy-eyeballs reconnect (`mobile/macos/Shared/RemoteSync.swift`)**: `EndpointBook` persists discovered, manual, and last-working URLs keyed by `host_id`, and `EndpointResolver` races probes while pinning `host_id`.
- **Devices & Roles (`mcp/src/roles.rs`, `mobile/macos/Shared/DeviceRoles.swift`)**: `host_type()` already reports `"linux"` on Linux, and iOS `DeviceIdentity` already recognizes `"linux"` and `"nas"`.
- **Thumbnail & sidecar browsing (`mobile/macos/Shared/ThumbnailStore.swift`, `PreviewStore.swift`)**: The iPhone grid loads previews from `/v1/previews/pack`, `/v1/previews/blob`, and `/v1/thumb`, and the photo viewer loads screen-resolution previews from `/v1/previews/screen` (cached on the phone) plus sidecars from `/v1/sidecars`.

## Gap List
1. **Headless daemon lifecycle (`mcp/src/lan.rs`, `mcp/src/main.rs`)**: `albumen-mcp --serve-lan` calls `wait_stdin()` and exits immediately on stdin EOF, which stops it immediately under `systemd` (`StandardInput=null`) or detached headless shells. Add `--stay-open` (and `ALBUMEN_LAN_STAY_OPEN=1`) so a headless service stays running until terminated by a signal, while preserving stdin-EOF shutdown for desktop parent apps.
2. **Headless pairing CLI (`mcp/src/main.rs`, `mcp/src/lan.rs`)**: On a headless Linux/NAS server without the Mac app UI, there is no user-facing command to mint a one-time pairing link. Add `albumen-mcp --pair-link` (reads `lan-server.json` in the data folder, calls loopback `POST /v1/admin/pairing` with `admin_token`, and prints the one-time `albumen://pair?...` link).
3. **Cross-platform screen previews on Linux/NAS (`mcp/src/grid_previews.rs`, `mcp/src/thumbnail.rs`)**: `screen_preview()` only decodes JPEG in Rust and falls back solely to macOS `sips` for every other format, so opening PNG, WebP, TIFF, or HEIC photos served from Linux fails. Keep JPEG decoding in Rust (`image` crate with EXIF orientation), and for non-JPEG formats try `sips` (macOS) and fall back to `ffmpeg` (Linux/NAS/cross-platform) in both `external_preview` (grid thumbnails) and `screen_preview` (viewer previews).
4. **Linux mDNS/Bonjour advertisement (`mcp/src/lan.rs`)**: `start_bonjour()` is a no-op outside macOS. On Linux, publish `_albumen._tcp` with `id=<device_id>` and `txtvers=1` via `avahi-publish-service` when present on `PATH`, behind the same stdin-pipe watcher so it cleans up on exit.
5. **General-case non-Mac wording (`mcp/src/lan.rs`, `mobile/macos/iOS/AlbumenIOSApp.swift`, `mobile/macos/iOS/PhoneBackup.swift`, `mobile/macos/Shared/DeviceRoles.swift`)**: Replace Mac-specific button and error copy (`"Connect to Mac"`, `"this Mac is busy..."`, `"remove a paired device on your Mac first"`, `"The paired Mac's address is not valid."`) with general library-computer wording, and allow `PairedMacCache.offlineCard` to accept a `deviceType` while preserving `"linux"`/`"nas"` in cached host profiles.

## Requirements Check (R1–R10)
- **R1 (0 originals or metadata lost):** All library reads use `SourceRoot::open_read`; `--pair-link` only calls loopback `/v1/admin/pairing`; no delete or mutate-original routes exist.
- **R2 (0 writes into users' photo folders or libraries):** Pairing state, `lan-server.json`, thumbnails, preview packs, and screen previews live exclusively under `ALBUMEN_HOME` / the platform data folder (`ensure_outside(library, home)`). Checked by `python3 scripts/check-dest-writes.py`.
- **R3 (100% of copies fingerprint-verified):** Unchanged; any uploaded originals continue to go through `ingest/src/dest.rs` with SHA-256 verification.
- **R4 (Scale):** Catalog streaming, packed grid thumbnails, and cached screen previews avoid transferring originals during browsing.
- **R5 (Viewers browse only from thumbnails and sidecars):** Grid browsing uses `/v1/previews/pack`, `/v1/previews/blob`, and `/v1/thumb`; opening a photo uses `/v1/previews/screen` and `/v1/sidecars`. The phone never fetches photo originals (`/v1/originals` or `/v1/media` for stills) to browse or build thumbnails. Verified by automated request-log checks.
- **R6 (iPhone grid >=75% of screen):** Unchanged, covered by `PhoneLayoutTests`.
- **R7 (Out of the box):** No accounts, no relays, no port forwarding, no nags. Single-command daemon (`--serve-lan --stay-open`) and single-command pairing (`--pair-link`) work cleanly on Ubuntu/Linux/NAS.
- **R8 (Self-healing):** Clean `lan-server.json` and mDNS teardown on exit; `EndpointResolver` reconnects automatically across LAN/Tailscale/port changes pinned to `host_id`.
- **R9 (General case):** Zero hardcoded hostnames, IPs, paths, or user-specific setup.
- **R10 (Latency):** Screen and grid previews are built once on the server and cached on the phone's `PreviewStore`.
