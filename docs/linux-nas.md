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

The library page listens on port 47820. Open `http://<nas-address>:47820/` from a browser on the same network. The photo folder is read-only. Albumen state goes to `/data` in Docker, or `/var/lib/albumen` for the systemd install. The photo folder needs to be readable by the container user or by the `albumen` service user.

### Docker Compose

From a clone of this repository, with Docker Compose available:

```bash
export ALBUMEN_LIBRARY_DIR=/path/to/photos
docker compose up -d
```

`ALBUMEN_LIBRARY_DIR` is mounted at `/library` read-only. Leave `ALBUMEN_DATA_DIR` unset to keep Albumen state in the named volume `albumen_data`, or set it to a directory outside the photo folder.

The same Compose file runs on Ubuntu, Debian, Raspberry Pi OS, TrueNAS SCALE, and Synology Container Manager. Point the library path at the dataset or shared folder that already holds the photos.

### systemd install

On Ubuntu, Debian, or Raspberry Pi OS:

```bash
sudo packaging/linux/install-linux.sh --library /path/to/photos
```

The installer places `albumen` in `/usr/local/bin`, writes `/etc/albumen/albumen.env`, and starts `albumen.service`. It refuses a data folder that sits inside the photo folder. When the local page returns HTTP 200, it prints the LAN URL.

If `ufw` is active, the installer prints the one-line rule that opens port 47820. Pass `--allow-lan` to apply that rule.

```bash
sudo packaging/linux/install-linux.sh --uninstall
```

Uninstall stops the service and removes the unit, the environment file, and the installed binary. Photo folders stay as they are.
