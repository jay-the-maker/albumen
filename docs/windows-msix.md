# Albumen on Windows: Microsoft Store package and GitHub download

Albumen on Windows is the same set of programs as the release archive: `albumen.exe`, `albumen-mcp.exe`, and `albumen-receive.exe`. The MSIX package adds `albumen-app.exe`, the Start menu entry, which runs `albumen browse` and opens the library in the browser on this computer.

## Build the package

```powershell
cargo build --release --locked -p albumen -p albumen-mcp -p albumen-receive
cargo build --release --locked -p albumen --bin albumen-app
powershell -NoProfile -File scripts/package-msix.ps1 -BinDir target\release -OutDir .
```

This writes `albumen-windows-x86_64.msix` and `albumen-windows-x86_64.msix.sha256`. The script needs MakeAppx from the Windows SDK and Python 3 for the logo assets, which `scripts/generate-windows-assets.py` draws from the same icon as the iPhone app. The package is unsigned.

The CI job `package release archive (windows-2025)` builds the package on every pull request and uploads it as `release-albumen-windows-x86_64-msix`. The release workflow builds it for x64 and ARM64.

## Identity

`packaging/windows/AppxManifest.xml` is a template. Before a Store submission, fill in the three values from Partner Center, under the app's Product management, then Product identity:

| Manifest | Partner Center | Parameter |
| --- | --- | --- |
| Package/Identity/Name | Package/Identity/Name | `-IdentityName` or `ALBUMEN_MSIX_IDENTITY_NAME` |
| Package/Identity/Publisher | Package/Identity/Publisher | `-Publisher` or `ALBUMEN_MSIX_PUBLISHER` |
| Package/Properties/PublisherDisplayName | Package/Properties/PublisherDisplayName | `-PublisherDisplayName` or `ALBUMEN_MSIX_PUBLISHER_DISPLAY_NAME` |

Without them the package uses placeholder values, which are fine for CI and local tests only. The Store signs Store submissions itself, so the Store package stays unsigned.

The package version is four numbers, starts above 0, and ends in `.0`, because the Store reserves the last part. The default is `1.0.0.0`.

## Where Albumen keeps its data

| How Albumen runs | Data folder |
| --- | --- |
| Release archive or plain binaries | `%APPDATA%\Albumen\albumen` |
| Installed MSIX package | `%LOCALAPPDATA%\Packages\<package family>\LocalState` |
| Any, with `ALBUMEN_HOME` set | `ALBUMEN_HOME` |

A process started from the installed package has package identity, and Albumen then keeps its catalog, thumbnails, and remembered folder in the package's `LocalState` folder. Uninstalling the package removes that folder only if the user chooses to remove app data. In every case Albumen writes only its own data folder and archive copies it is asked to make. Photo folders are only read.

## Reading photo folders

The package is a full-trust packaged desktop app (`EntryPoint="Windows.FullTrustApplication"` with the `runFullTrust` capability). It runs with the user's own rights, so it reads the folders the user points it at, on any drive or network share, with no permission prompt. It does not declare `broadFileSystemAccess`, which is a restricted capability that Store submission reviews and that the user can switch off in Settings, Privacy, File system. The library page asks for a folder path when none is remembered, as it does outside the package.

## Installing a test package locally

Windows installs an MSIX only when it is signed by a certificate the computer trusts, or, on Windows 11, when it is an unsigned package with the unsigned-package OID installed with `-AllowUnsigned` from an administrator PowerShell.

```powershell
powershell -NoProfile -File scripts/package-msix.ps1 -BinDir target\release -OutDir . -UnsignedTestIdentity
Add-AppxPackage -Path .\albumen-windows-x86_64.msix -AllowUnsigned
```

A signed test package uses a self-signed certificate whose subject equals the manifest Publisher, trusted in Local Machine\Trusted People or Trusted Root. Creating and trusting that certificate changes machine settings.

## GitHub download

The GitHub download stays the release archive `albumen-windows-x86_64.tar.gz`, installed by `scripts/install.ps1`, which checks the SHA-256 and the signatures. The unsigned MSIX is a build artifact for Store submission and testing. An MSIX on GitHub would need its own signature before Windows installs it.
