# Archive readiness over the Atlas albumen test share (2026-12-15)

Commit under test: e1030efcfeb05d438c49431bd5763170e4175536 plus the three Windows fixes in this commit.
Client: the garage PC (Windows 11, Windows build of albumen, release profile). Destination: the `albumen` SMB share, mapped to a drive letter with `net use`. Synthetic data only. Nothing was written to the archive share or to the RAID.

## Link used

- The 10.0.0.107 address is Atlas's Wi-Fi adapter. A raw 100 MB write from the garage PC took 54.5 s (1.8 MiB/s) and a read 4.7 MiB/s. The first kill attempt there, through albumen, ran at 2.78 MiB/s.
- The same SMB service answers on Atlas's wired link-local address. That port negotiated 100 Mb/s (ethtool: Speed 100Mb/s, Full). A raw 1.5 GB write took 266 s (5.4 MiB/s).
- All results below, except the Wi-Fi figures above, are from the wired address. Nothing on Atlas, the garage PC or the Mac was reconfigured.

## Results

| Check | Status | Evidence |
|---|---|---|
| 6a kill (TerminateProcess mid big file) then resume | PASS | resume exit 0 in 101 s, 1 file copied, second resume copied 0, partials 0, sha256 verified over SMB: 5 OK 0 bad, source hashes and mtimes unchanged |
| 6b network drop (client `net use Z: /delete /y` mid big file) then resume | PASS | albumen stopped with "An unexpected network error occurred (os error 59)", 1 partial left, remount, resume exit 0 in 114 s, second resume copied 0, partials 0, sha256 verified over SMB: 5 OK 0 bad, source unchanged |
| 7a low-space stop | PASS | `--reserve 1000T` exits 1 with "not enough space", 0 files created on the share |
| 7b 50 GiB synthetic stream to the share | IN-PROGRESS | started 2026-12-15T07:46:12 PT, `--synthetic-size 50G --eta-for 1T`. The partial grew from 580911104 bytes at 07:48:10 to 711983104 bytes at 07:48:32 (5.7 MiB/s). At that rate 50 GiB takes about 2.6 h and 1 TiB about 52 h. The result lines are written to log-4-throughput50G.txt on the garage PC and are not in this commit |

Scale of 6a and 6b: 4 x 25 MB files plus one 300 MB file, so the interrupt lands inside the large file. The 8-file corpus in atlas-readiness.sh finishes before a link drop can be injected.

## Findings

1. The Windows build of the e1030efc archive path did not compile. Three fixes are in this commit:
   - `win/src/lib.rs`: `SYSTEMTIME` lives in `Win32::Foundation` in windows-sys 0.59.
   - `ingest/src/import_dest/volume.rs`: `volume_serial_number` is unstable on stable Rust, so the Windows device id is `None`. The mount point and volume uuid still identify the volume.
   - `ingest/src/dest.rs`: a directory flush on an SMB share returns ERROR_INVALID_FUNCTION (1) or ERROR_NOT_SUPPORTED (50). The doc comment says a failed flush only warns, but the code returned an error and every copy to an SMB share stopped at the first date folder. It now warns once and goes on. File data is still synced and renames are still write-through. Any other flush error is still an error.
2. The per-file throughput line over the first 20 files was 2.7 MiB/s on Wi-Fi. A 50 GiB copy over that link is about 5 h.
3. atlas-readiness.sh item 6 "drop" uses chmod, which does nothing on an SMB share. These results use a real client-side session drop instead.

## Rerun

On the garage PC: `powershell -NoProfile -File C:\Users\j\Downloads\bot-offload\atlas-run\driver.ps1` runs the share mount, 7a, 6a, 6b and 7b in order. Per-step logs are log-0 to log-4 in the same folder, and log-done.txt appears at the end.
