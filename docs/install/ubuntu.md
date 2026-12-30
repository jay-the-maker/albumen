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
