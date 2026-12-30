# Install Albumen on Ubuntu

Albumen installs the normal Ubuntu way: add the Albumen apt source once, then
`sudo apt install albumen`. Later versions arrive with `sudo apt upgrade`,
together with the rest of the system updates.

> **Not live yet.** The apt source is not published. The address below is a
> placeholder (`https://albumen.example.invalid/apt`) until the repository
> goes live. Until then, install the downloaded package with
> `sudo apt install ./albumen_<version>_amd64.deb`.

## One-time setup

Add the Albumen signing key and apt source:

```
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSL https://albumen.example.invalid/apt/albumen-archive-keyring.gpg \
  -o /etc/apt/keyrings/albumen-archive-keyring.gpg
sudo chmod 0644 /etc/apt/keyrings/albumen-archive-keyring.gpg
sudo tee /etc/apt/sources.list.d/albumen.sources >/dev/null <<'EOF'
Types: deb
URIs: https://albumen.example.invalid/apt
Suites: stable
Components: main
Architectures: amd64
Signed-By: /etc/apt/keyrings/albumen-archive-keyring.gpg
EOF
```

## Install

```
sudo apt update
sudo apt install albumen
```

The install creates the `albumen` service user, enables the library server
(`albumen.service`), and enables the weekly scrub timer
(`albumen-scrub.timer`). `ffmpeg` and `avahi-daemon` are recommended and
installed by default; `--no-install-recommends` leaves them out.

## Choose the photo folder

Set `ALBUMEN_LIBRARY` in `/etc/albumen/albumen.env` to the folder to serve,
then restart the service:

```
sudoedit /etc/albumen/albumen.env
sudo systemctl restart albumen
```

The photo folder is only read. Albumen keeps its catalog, thumbnails, and
pairing records in `/var/lib/albumen`.

## Choose where backups are saved

Installing or updating Albumen does not choose an archive folder. To choose one
from the command line, run the command as the `albumen` user. The folder must
already exist and be writable by that user, and it must be separate from the photo
library and from `/var/lib/albumen`: neither inside them nor containing them.

```
sudo -u albumen env ALBUMEN_HOME=/var/lib/albumen albumen-mcp archive set /srv/albumen/archive
sudo -u albumen env ALBUMEN_HOME=/var/lib/albumen albumen-mcp archive show
sudo -u albumen env ALBUMEN_HOME=/var/lib/albumen albumen-mcp archive off
```

The same setting appears in Devices & Roles on paired devices and applies to
the next request without restarting the server. `archive off` stops new backups
and keeps the files already saved. The setting is stored in `/var/lib/albumen`
and survives package updates.

`ALBUMEN_HOME` selects Albumen's data folder, as it does for `--pair-link`;
without it, the command uses the current user's default data folder.
`archive set` checks the folder against `ALBUMEN_LIBRARY`, `--library`, the
library recorded by the server, and, for the Ubuntu service, `/etc/albumen/albumen.env`.

The `albumen` user needs Unix write and execute permission on the archive
folder, and execute permission on each of its parent folders. For example, to
create a new archive folder owned by that user, run:

```
sudo install -d -o albumen -g albumen -m 0750 /srv/albumen/archive
```

After that, the `archive set` command above is enough; the service needs no
systemd drop-in and no restart. System directories remain read-only to the
service, and Albumen only reads the photo library. The server refuses an
archive folder that overlaps the photo library, whether it was chosen from the
command line or in Devices & Roles.

Choose an archive folder outside `/home`, `/root` and `/run/user`, such as
`/srv/albumen/archive` or a drive mounted under `/mnt` or `/media`. The
service keeps home folders read-only (`ProtectHome=read-only`). It also keeps
`/usr`, `/boot` and `/etc` read-only, and its `/tmp` is private. To give
the photo library an additional operating-system guarantee, keep its Unix
permissions read-only for the `albumen` user, or mount it read-only.

## Updates

```
sudo apt update
sudo apt upgrade
```

## Remove

```
sudo apt remove albumen
```

Removing the package leaves `/var/lib/albumen` and your photo folder in
place. To stop using the apt source, remove
`/etc/apt/sources.list.d/albumen.sources`.
