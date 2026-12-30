# Apt repository for Ubuntu

Status: published on GitHub Pages at
`https://jay-the-maker.github.io/albumen/apt/`. Jay approved going live on
2026-12-29.

## Goal

Ubuntu users install Albumen the normal way (requirement R7): a one-time
source setup, then `sudo apt install albumen`, and updates through
`sudo apt upgrade`. The setup matches the pattern used by widely installed
Ubuntu apps: a keyring in `/etc/apt/keyrings` and a deb822 `.sources` file
in `/etc/apt/sources.list.d`. The user steps are in
[docs/install/ubuntu.md](../install/ubuntu.md).

## Layout

`scripts/build-apt-repo.sh` builds a standard repository from one or more
`.deb` files with `dpkg-scanpackages`, `apt-ftparchive`, and `gpg`:

```
pool/main/a/albumen/albumen_<version>_<arch>.deb
dists/stable/main/binary-<arch>/Packages
dists/stable/main/binary-<arch>/Packages.gz
dists/stable/Release
dists/stable/Release.gpg
dists/stable/InRelease
albumen-archive-keyring.gpg
albumen-archive-keyring.asc
```

Every architecture found in the packages is indexed, so an arm64 package is
picked up as soon as one is built. Today the release workflow builds amd64.
`--existing` starts from an earlier copy of the repository, so earlier
releases stay listed (`dpkg-scanpackages --multiversion`) and users can
install a specific version. The script refuses to replace a published
version with different contents; a changed package needs a higher version.

## Versions

`scripts/deb-version.sh` turns a release tag into the Debian version:
`v0.2.0` becomes `0.2.0`, and a prerelease such as `v0.2.0-rc.1` becomes
`0.2.0~rc.1`, which apt orders before `0.2.0`. `--check` fails when a
release is not newer than the previous one. `scripts/build-deb.sh
--release-tag TAG` stamps that version into the package. Builds without a
tag keep the version in `cli/Cargo.toml`.

Each release tag must be higher than the one before it. The release tags so
far are `v0.1.0` and `v0.1.1`, so the next release is `v0.1.2` or higher.

## Release workflow

`.github/workflows/apt-repo.yml` runs on release tags and on
`workflow_dispatch`. A release tag publishes that release, after checking
that its version increases. `workflow_dispatch` on `main` publishes the
version in `cli/Cargo.toml`, so the current main can be published without a
new tag. The workflow builds the `.deb`, adds it to the packages already
published, signs the repository, and deploys it to GitHub Pages.

The repository is signed with `ALBUMEN_APT_SIGNING_KEY`. The workflow stops
if that secret is missing or if the imported key does not match
`packaging/apt/albumen-archive-keyring.asc`.

## Checks

`scripts/check-apt-repo.sh` runs in the `ubuntu package` CI job. It builds
a repository signed with a throwaway test key created for that run, adds it
in a clean Ubuntu 24.04 container as a `file:` source with `signed-by`,
runs `apt install albumen`, confirms the service unit and the weekly scrub
timer are installed, confirms apt refuses a repository signed by another
key, then adds a version-bumped package and confirms `apt upgrade` installs
it. On a machine without docker or podman,
`ALBUMEN_APT_CHECK_CHROOT=1` uses a clean Ubuntu 24.04 chroot built with
mmdebstrap instead.

## Where the repository lives

GitHub Pages on the `jay-the-maker/albumen` repository, served at
`https://jay-the-maker.github.io/albumen/apt/`. It is static hosting of
plain files, needs no new service, and is served over HTTPS. Each release
would add its packages to the published tree and rebuild the signed indexes
from the full set.

Alternatives: a separate repository such as `jay-the-maker/albumen-apt`
published with Pages, which keeps generated files out of the source
repository; or files attached to GitHub releases, which apt cannot use
directly because it expects the `dists/` and `pool/` layout at one address.

## Signing-key custody

- A dedicated key used only to sign the Albumen apt repository, separate
  from any personal key.
- The private key is stored only as a GitHub Actions secret
  (`ALBUMEN_APT_SIGNING_KEY`, plus `ALBUMEN_APT_SIGNING_KEY_PASSPHRASE` if
  the key has a passphrase). It is never committed to the repository.
- An offline backup of the private key and its revocation certificate is
  kept by Jay.
- CI checks use throwaway keys generated during the run and discarded with
  the run's scratch folder.
- The dedicated signing key is Ed25519, created 2026-12-30 UTC, and expires
  on 2028-12-29. Its fingerprint is
  `DF35CE88AF899BF0820A80960F1971C7A6E2E399`. The armored public key is committed as
  `packaging/apt/albumen-archive-keyring.asc`. The published repository
  also serves the binary keyring `albumen-archive-keyring.gpg`.
- The key has no passphrase, so CI can sign without one.
- Rotate the key before it expires, following the steps below.

## Key rotation

1. Generate the new key and publish its public key in the keyring file.
2. For a transition period, publish a keyring that holds both the old and
   the new public key, and sign `Release` with both keys, so machines that
   still have the old keyring and machines that fetched the new one both
   verify.
3. After users have had time to receive the updated keyring through normal
   updates, sign with the new key only.
4. If a key is compromised, publish its revocation certificate, replace the
   keyring, and tell users in the release notes to refresh the keyring.

## Going live

Jay approved going live on 2026-12-29: GitHub Pages as the host, the
dedicated signing key, and publishing. The install address in
`docs/install/ubuntu.md` is the live address.

## Configuration and state across upgrades

`/etc/albumen/albumen.env` is a dpkg conffile (`packaging/debian/conffiles`),
so an administrator's edits, such as `ALBUMEN_LIBRARY`, are kept when
`apt upgrade` installs a newer version. The upgrade check edits
`ALBUMEN_LIBRARY`, writes devices and roles state
(`device-roles.json` and `paired-devices.json`) in `/var/lib/albumen`,
upgrades, and confirms the edit is kept and `/var/lib/albumen` is unchanged.
