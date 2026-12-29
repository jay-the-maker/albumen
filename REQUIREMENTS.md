# Albumen requirements

These are the charter requirements, R1 through R10. `scripts/requirements-gate.sh` runs the automated checks listed under each one and exits nonzero if any check fails. `scripts/build-apple.sh` installs a build on a device only after that gate has passed for the same commit, unless the emergency override `ALBUMEN_SKIP_REQUIREMENTS_GATE=1` is set.

## R1. 0 originals or metadata lost

- `cargo test -p albumen-mcp --locked` covers import, originals and sidecar handling.
- Device roles are part of what Albumen keeps for each device. A device set as a Source keeps sending: roles change only through an explicit user edit addressed to that device's real stable id, and "this", empty and unknown ids are refused.
  - `cargo test -p albumen-mcp --locked --test lan_server ambiguous_device_ids_are_refused_and_an_edit_lands_only_on_its_target`
  - `python3 scripts/device-roles-model.py`

## R2. 0 writes into users' photo folders or libraries

Albumen writes only its own data folder and the archive copies it makes.

- `python3 scripts/check-dest-writes.py`

## R3. 100% of copies fingerprint-verified

- `cargo test -p albumen-mcp --locked --test fingerprint_index`

## R4. Scale

About 40 TB and about 6M files a year, about 400 TB and about 60M files after 10 years, for a family of 20. Tolerance not yet set.

## R5. Viewers browse from thumbnails and sidecars

Viewers browse only from thumbnails and sidecars, thumbnails are built once, and the phone never builds them from originals.

- `swift test` (preview and saved-library tests in `mobile/macos`)
- Thumbnails the phone has fetched stay in its own data folder, and the grid draws them from that cache, including when the archive is down.
  - `swift test --filter testSavedThumbnailsAreReadableWithNoServer`
  - `bash scripts/check-grid-thumbnails.sh` (simulator, synthetic library, server up and server down)
- Pairing follows a Bonjour advertisement only when the advertised device id is the paired archive's id, including after a port change, and ignores a different id.
  - `swift test --filter testPairingFollowsAPortChangeOnlyForTheSameDeviceId`

## R6. iPhone grid fills the screen

The iPhone grid takes at least 75% of the screen.

- `swift test` (layout tests in `mobile/macos`)

## R7. Works out of the box

No accounts, no nags, sane defaults, and installs like a normal Ubuntu app.

- `swift test` (pairing and launch tests)
- Sane defaults include no implicit role changes: relaunching, going offline and back online, and flushing queued edits leave every device's roles as they were. A stale queued edit loses to a newer one, and the conflict is shown.
  - `python3 scripts/device-roles-model.py`
  - simulator UITest `testDevicesRolesStayPut`, run online, offline and online again

## R8. Self-healing, with a scheduled scrub

- While the Mac is the archive, the Mac app keeps its library server running and starts it again if it stops. A login item is offered and stays off until the person turns it on.
  - `bash scripts/check-archive-server.sh`
- `albumen scrub` re-fingerprints recorded archive copies, rebuilds missing or corrupt thumbnails and transcript sidecars in the data folder, keeps a cursor so a large library is covered over several runs, and leaves photo folders unchanged. The Ubuntu package runs it weekly from `albumen-scrub.timer`.
  - `bash scripts/check-scrub.sh`

## R9. General case

Nothing is hardcoded to one person's setup.

- The paired archive stays visible in Devices & Roles when it cannot be reached, labeled as the archive, using its own saved name. A Source names the archive it sends to, using that device's own name.
  - simulator UITest `testDevicesRolesCard`
  - `swift test --filter PairedMacCacheTests`

## R10. Latency

Grid-scroll and open-photo latency. Targets not yet set.

The [iPhone speed baseline](docs/design/speed-baseline.md) records measured simulator results and proposed targets.

Proposed, not yet approved: on a synthetic library, visible grid tiles are filled from thumbnails within 2 seconds after the grid appears. This proposal is recorded because the R10 target is not set.

- `bash scripts/check-grid-thumbnails.sh`

Proposed, not yet approved: a grid preview's shorter edge is at least 640 pixels when the original is that large, which covers a 3-across photo tile (about 426 pixels) and a 2-across event card (about 579 pixels) on a 3x, 430-point-wide phone. The viewer shows the saved grid thumbnail immediately, then swaps in a screen preview whose longest edge is up to 2796 pixels, built once on the server and cached in the phone's data folder. Proposed budget: that swap finishes within 3 seconds on the local network.
