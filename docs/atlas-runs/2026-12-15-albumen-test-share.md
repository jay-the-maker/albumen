# Archive readiness over the Atlas albumen test share (2026-12-15)

Commit under test: e1030efcfeb05d438c49431bd5763170e4175536 plus the three Windows fixes from a185932.
Client: the garage PC (Windows 11, Windows build of albumen, release profile). Destination: the `albumen` SMB share, mapped to a drive letter with `net use`. Synthetic data only. Nothing was written to the archive share or to the RAID.

## Which network path carried the data (corrected 2026-12-15 08:35 PT)

An earlier version of this page said the runs went over Atlas's wired port. That was not verified, and the counters say it was wrong.

- Z: was mapped to \\169.254.10.7\albumen, the address of Atlas's wired port (eno1). The share answered, but that does not show which cable carried the bytes.
- Software Lead sampled Atlas's interface counters at 08:12 while the 50 GiB partial grew by 8,388,608 bytes: the Wi-Fi adapter (wlx90de8032be9f) received 13,687,586 bytes and eno1 received 218.
- Proof copy at 2026-12-15T08:34:06 PT, with Z: still mapped to the link-local address: one 314,572,800-byte file (300 MiB) written to the share in 47.4 s (6.33 MiB/s). Atlas rx_bytes before and after: eno1 grew by 3,440 bytes, wlx90de8032be9f grew by 335,398,178 bytes. The data went over Wi-Fi.
- Cumulative counters since Atlas booted (uptime 8 h 38 min) at 08:32:33: eno1 21,862,235 bytes, wlx90de8032be9f 20,725,497,706 bytes.
- Likely cause: SMB multichannel. Samba 4.19.5 on Atlas has `server multi channel support = Yes`. The garage PC held two established connections to port 445 at 08:32: 169.254.188.245:57333 to 169.254.10.7 and 10.0.0.101:57334 to 10.0.0.107 (consecutive source ports). `smbstatus` showed a single session from 169.254.188.245, opened 07:44:07 PT, so the second connection looks like an extra channel of that session, which Windows reaches through the server's Wi-Fi address. This is inferred from the connection list; the client-side multichannel view needs an elevated shell, which the run did not have.
- Every result below was therefore measured over the Wi-Fi path, even though the drive was mapped to the wired address. Nothing here has been run over a proven wired path yet.
- Atlas's wired port, eno1, negotiated 100 Mb/s full duplex (ethtool on Atlas). That is a ceiling of about 11 MiB/s on that port even once the path is forced.
- Nothing on Atlas, the garage PC network or the Mac was reconfigured, and no global SMB client setting was changed.

## Results (all over an unverified path, which the counters show was Wi-Fi)

| Check | Status | Evidence |
|---|---|---|
| 6a kill (TerminateProcess mid big file) then resume | PASS over an unverified path | resume exit 0 in 101 s, 1 file copied, second resume copied 0, partials 0, sha256 verified over SMB: 5 OK 0 bad, source hashes and mtimes unchanged |
| 6b network drop (client `net use Z: /delete /y` mid big file) then resume | PASS over an unverified path | albumen stopped with "An unexpected network error occurred (os error 59)", 1 partial left, remount, resume exit 0 in 114 s, second resume copied 0, partials 0, sha256 verified over SMB: 5 OK 0 bad, source unchanged |
| 7a low-space stop | PASS over an unverified path | `--reserve 1000T` exits 1 with "not enough space", 0 files created on the share |
| 7b 50 GiB synthetic stream to the share | NOT COMPLETE, stopped on purpose | started 2026-12-15T07:46:12 PT with `--synthetic-size 50G --eta-for 1T`, stopped at 08:32:25 PT by process id (driver, run7 and albumen.exe, all started by this run) with a 10,825,498,624-byte partial, about 10.08 GiB. Average 3.72 MiB/s over Wi-Fi, which would take about 78 h per TiB. Not a pass or a fail. It needs a rerun over a proven path, and an Ubuntu upgrade and reboot of Atlas is pending |

Scale of 6a and 6b: 4 x 25 MB files plus one 300 MB file, so the interrupt lands inside the large file. The 8-file corpus in atlas-readiness.sh finishes before a link drop can be injected.

## Findings

1. The Windows build of the e1030efc archive path did not compile. Three fixes went in with a185932:
   - `win/src/lib.rs`: `SYSTEMTIME` lives in `Win32::Foundation` in windows-sys 0.59.
   - `ingest/src/import_dest/volume.rs`: `volume_serial_number` is unstable on stable Rust, so the Windows device id is `None`. The mount point and volume uuid still identify the volume.
   - `ingest/src/dest.rs`: a directory flush on an SMB share returns ERROR_INVALID_FUNCTION (1) or ERROR_NOT_SUPPORTED (50). The doc comment says a failed flush only warns, but the code returned an error and every copy to an SMB share stopped at the first date folder. It now warns once and goes on. File data is still synced and renames are still write-through. Any other flush error is still an error.
2. Windows SMB multichannel can send traffic over a second adapter even when the drive is mapped to one address. Any throughput number from this client has to come with the per-interface byte counts of the server, as above.
3. atlas-readiness.sh item 6 "drop" uses chmod, which does nothing on an SMB share. These results use a real client-side session drop instead.

## Rerun

On the garage PC: `powershell -NoProfile -File C:\Users\j\Downloads\bot-offload\atlas-run\driver.ps1` runs the share mount, 7a, 6a, 6b and 7b in order. Per-step logs are log-0 to log-4 in the same folder, and log-done.txt appears at the end. Path proof only: `powershell -NoProfile -File C:\Users\j\Downloads\bot-offload\atlas-run\pathproof.ps1` copies 300 MiB and prints the per-interface byte deltas read from Atlas over ssh.
