# Linux and NAS

Albumen runs beside the photos you already keep. Originals stay in that folder. Catalogs, thumbnails, and other Albumen state stay in Albumen's data folder.

Two paths cover a NAS. Pick the one that matches where the files already live.

## Plain storage over SMB or S3

The NAS stays a file share. Nothing is installed on it.

Mount the share, or point Albumen at the S3 prefix, from a computer that already runs Albumen. A mounted SMB share is an ordinary directory. Archive, browse, and export read that tree and write only to a destination you choose.

```bash
albumen archive --source ~/Pictures --dest /mnt/photos
albumen browse --library /mnt/photos --no-open
```

S3-compatible storage uses the same commands with an `s3://` destination. The copy steps are in [backup-to-nas.md](backup-to-nas.md).

## Run Albumen on the NAS

The library page listens on port 47820. Open `http://<nas-address>:47820/` from a browser on the same network. After Avahi is running, `hostname.local:47820` reaches the same page. The photo folder is read-only. Albumen state goes to `/var/lib/albumen` for the Debian package and the systemd install, or `/data` in Docker. The photo folder needs to be readable by the `albumen` service user or by the container user.

### Debian and Ubuntu package

Build the package, or copy a built `.deb` onto the machine, then install it:

```bash
bash scripts/build-deb.sh
sudo apt install ./dist/albumen_<version>_<arch>.deb
```

The package installs `/usr/bin/albumen`, starts `albumen.service`, and serves the library page on port 47820. Immediately after install, open `http://127.0.0.1:47820/` and choose the photo folder. That choice is saved in `/var/lib/albumen/browse.json`. You can also set `ALBUMEN_LIBRARY` in `/etc/albumen/albumen.env`. Paths with spaces stay intact because the service reads the folder from the environment or from that saved file.

`albumen manifest` writes a GNU `SHA256SUMS` list for a library. `albumen export` writes the same list beside `ALBUMEN-MANIFEST.txt`. From the library or the export directory, `sha256sum -c SHA256SUMS` checks every listed file.

`albumen scrub` re-hashes the library against that list and writes a JSONL report under `/var/lib/albumen/scrub`. The photo folder stays as it is. The package enables `albumen-scrub.timer`, which runs a low-priority scrub once a week. Until a library is chosen, the timer exits cleanly.

If UFW is active:

```bash
sudo ufw allow Albumen
```

Avahi advertises `_albumen._tcp` and `_http._tcp` on port 47820 when `avahi-daemon` is installed.

### Docker Compose

From a clone of this repository, with Docker Compose available:

```bash
export ALBUMEN_LIBRARY_DIR=/path/to/photos
docker compose up -d
```

The browse service mounts `ALBUMEN_LIBRARY_DIR` at `/library` read-only. Leave `ALBUMEN_DATA_DIR` unset to keep Albumen state in the named volume `albumen_data`, or set it to a directory outside the photo folder.

The same Compose file also starts the headless `albumen-receive` service. That service mounts `ALBUMEN_LIBRARY_DIR` at `/library` writable. It is the append-only verified writer: each finished camera upload is stored with `copy_verify` in `YYYY/YYYY-MM-DD/` from the embedded capture day, or in `_undated/` when that day is missing. The stored file is the camera bytes, and that folder opens without Albumen. An existing original is never overwritten. Receipts, ledgers, and the camera password stay in `/data`. Leave `ALBUMEN_RECEIVE_DATA_DIR` unset to keep that state in the named volume `albumen_receive_data`. The library folder needs to be writable by uid 10001, the user inside the receive container. Uploads stream to disk in fixed-size chunks, so a large video uses the same memory as a small photo.

A camera talks to WebDAV on port 8080 as user `camera`. When `ALBUMEN_RECEIVE_PASSWORD` is unset, the container writes a password to `/data/receive-password` on first start and reads that file on later starts. `GET /health` returns `{"status":"ok"}` while the listener is up.

The published receive image is `ghcr.io/jay-the-maker/albumen-receive`. A tag `v0.1.0` publishes `ghcr.io/jay-the-maker/albumen-receive:0.1.0` for `linux/amd64` and `linux/arm64`. From a clone, `docker compose up -d` builds that image locally as `albumen-receive:local`. To run the published image:

```bash
docker pull ghcr.io/jay-the-maker/albumen-receive:0.1.0
docker run -d --name albumen-receive \
  -p 8080:8080 \
  -v /path/to/photos:/library \
  -v albumen_receive_data:/data \
  ghcr.io/jay-the-maker/albumen-receive:0.1.0
```

The same Compose file runs on Ubuntu, Debian, Raspberry Pi OS, TrueNAS SCALE, and Synology Container Manager. Point the library path at the dataset or shared folder that already holds the photos.

### Application catalogs

Each NAS catalog installs the same two images. Browse mounts the photo folder at `/library` read-only and keeps Albumen state in `/data`. Receive listens on port 8080 and stores verified originals in the library.

- Unraid Community Applications: [`packaging/nas/unraid/albumen.xml`](../packaging/nas/unraid/albumen.xml) for the library page (`ghcr.io/jay-the-maker/albumen:latest`) and [`packaging/nas/unraid/albumen-receive.xml`](../packaging/nas/unraid/albumen-receive.xml) for the camera receiver (`ghcr.io/jay-the-maker/albumen-receive:latest`).
- TrueNAS SCALE Electric Eel and later: [`packaging/nas/truenas/app.yaml`](../packaging/nas/truenas/app.yaml) and [`packaging/nas/truenas/docker-compose.yaml`](../packaging/nas/truenas/docker-compose.yaml). Paste the compose file under **Apps → Discover → Install via YAML**, then point the library bind at the dataset that already holds the photos.
- Synology DSM Container Manager: [`packaging/nas/synology/docker-compose.yml`](../packaging/nas/synology/docker-compose.yml) and [`packaging/nas/synology/README.md`](../packaging/nas/synology/README.md). The project mounts `/volume1/photo` at `/library` and keeps browse state in `/volume1/docker/albumen`.

A ZFS or Btrfs snapshot of the library stays bit-exact: [`scripts/check-snapshot-invariance.sh`](../scripts/check-snapshot-invariance.sh) compares each original in the snapshot with the stored file. Scan, search, and verify finish on a library mounted read-only.

### systemd install

On Ubuntu, Debian, or Raspberry Pi OS:

```bash
sudo packaging/linux/install-linux.sh --library /path/to/photos
```

The installer places `albumen` in `/usr/local/bin`, writes `/etc/albumen/albumen.env`, and starts `albumen.service`. The service reads the photo folder from that environment file, so a path with spaces stays intact. The installer refuses a data folder that sits inside the photo folder. When the local page returns HTTP 200, it prints the LAN URL.

If `ufw` is active, the installer prints the one-line rule that opens port 47820. Pass `--allow-lan` to apply that rule.

```bash
sudo packaging/linux/install-linux.sh --uninstall
```

Uninstall stops the service and removes the unit, the environment file, and the installed binary. Photo folders stay as they are.
