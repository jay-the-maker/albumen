# Archive readiness over the Atlas albumen test share (2026-12-15)

Commit under test: e1030efcfeb05d438c49431bd5763170e4175536 plus the three Windows fixes from a185932.
Client for the first four sections: the garage PC (Windows 11, Windows build of albumen, release profile). Destination: the `albumen` SMB share, mapped to a drive letter with `net use`. Synthetic data only. Nothing was written to the archive share or to the RAID.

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

## Garage PC results (all over an unverified path, which the counters show was Wi-Fi)

| Check | Status | Evidence |
|---|---|---|
| 6a kill (TerminateProcess mid big file) then resume | PASS over an unverified path | resume exit 0 in 101 s, 1 file copied, second resume copied 0, partials 0, sha256 verified over SMB: 5 OK 0 bad, source hashes and mtimes unchanged |
| 6b network drop (client `net use Z: /delete /y` mid big file) then resume | PASS over an unverified path | albumen stopped with "An unexpected network error occurred (os error 59)", 1 partial left, remount, resume exit 0 in 114 s, second resume copied 0, partials 0, sha256 verified over SMB: 5 OK 0 bad, source unchanged |
| 7a low-space stop | PASS over an unverified path | `--reserve 1000T` exits 1 with "not enough space", 0 files created on the share |
| 7b 50 GiB synthetic stream to the share | NOT COMPLETE, stopped on purpose | started 2026-12-15T07:46:12 PT with `--synthetic-size 50G --eta-for 1T`, stopped at 08:32:25 PT by process id (driver, run7 and albumen.exe, all started by this run) with a 10,825,498,624-byte partial, about 10.08 GiB. Average 3.72 MiB/s over Wi-Fi, which would take about 78 h per TiB. Not a pass or a fail. It needs a rerun over a proven path, and an Ubuntu upgrade and reboot of Atlas is pending |

Scale of 6a and 6b: 4 x 25 MB files plus one 300 MB file, so the interrupt lands inside the large file. The 8-file corpus in atlas-readiness.sh finishes before a link drop can be injected.

## Findings (garage PC runs)

1. The Windows build of the e1030efc archive path did not compile. Three fixes went in with a185932:
   - `win/src/lib.rs`: `SYSTEMTIME` lives in `Win32::Foundation` in windows-sys 0.59.
   - `ingest/src/import_dest/volume.rs`: `volume_serial_number` is unstable on stable Rust, so the Windows device id is `None`. The mount point and volume uuid still identify the volume.
   - `ingest/src/dest.rs`: a directory flush on an SMB share returns ERROR_INVALID_FUNCTION (1) or ERROR_NOT_SUPPORTED (50). The doc comment says a failed flush only warns, but the code returned an error and every copy to an SMB share stopped at the first date folder. It now warns once and goes on. File data is still synced and renames are still write-through. Any other flush error is still an error.
2. Windows SMB multichannel can send traffic over a second adapter even when the drive is mapped to one address. Any throughput number from this client has to come with the per-interface byte counts of the server, as above.
3. atlas-readiness.sh item 6 "drop" uses chmod, which does nothing on an SMB share. These results use a real client-side session drop instead.

## Rerun

On the garage PC: `powershell -NoProfile -File C:\Users\j\Downloads\bot-offload\atlas-run\driver.ps1` runs the share mount, 7a, 6a, 6b and 7b in order. Per-step logs are log-0 to log-4 in the same folder, and log-done.txt appears at the end. Path proof only: `powershell -NoProfile -File C:\Users\j\Downloads\bot-offload\atlas-run\pathproof.ps1` copies 300 MiB and prints the per-interface byte deltas read from Atlas over ssh.

## Mac mini results over Wi-Fi to //10.0.0.107/albumen (2026-12-15, Atlas on Ubuntu 26.04.1)

Client: the Mac mini (Jay's Mac mini, Wi-Fi en1, 10.0.0.156), release build of the CLI from this branch plus the macOS changes in this commit. The share was mounted with `mount_smbfs` to 10.0.0.107. The Mac has no link-local address, so it cannot reach Atlas's wired port; the path is Wi-Fi by construction. Synthetic data only, generated on the Mac under ~/albumen/runs/atlas-check, nothing written to the archive share or the RAID. Atlas was not changed.

### 6b network drop and resume: PASS

Run 094929 (`run6b.sh`): source = 4 x 25 MB files, one 1,500,000,000-byte big file, a duplicate and the errata files. albumen started at 09:49:32 PT. When the big file's partial appeared the script waited 8 s, then dropped the mount on the client with `umount -f`.

| Step | Result |
|---|---|
| drop | at 26 s, 8 s into the big file |
| albumen after the drop | exit 1 within 1 s, "Input/output error (os error 5)", partial left: 327,155,712 bytes (plus a 4,096-byte `._` stub) |
| remount, resume | exit 0 in 97 s, seen 9, copied 1, stored 1, duplicates 1, mismatches 0 |
| second resume | exit 0, copied 0, stored 0, mismatches 0 |
| partials after resume | 0 |
| sha256 verify of SHA256SUMS over the share | OK 5, not-OK 0 |
| source | unchanged (hash, size and mtime_ns identical before and after) |
| total wall | 134 s |
| Atlas rx_bytes, 09:49:27 to 09:51:49 | eno1 32,126 to 36,556 (+4,430); wlx90de8032be9f 480,660,090 to 2,485,113,999 (+2,004,453,909) |

The 2.0 GB on Wi-Fi covers the first pass, the 327 MB partial rewritten on resume and the read traffic of the checks. The wired port received 4,430 bytes.

An earlier attempt with a 300 MB big file, run 094742, is not a valid drop test: albumen had already finished and exited 0 when the mount was dropped, so the resume copied nothing. The big file was made larger and the wait shorter for run 094929.

### 7b 50 GiB synthetic stream: PASS

Run 095202 (`run7.sh 50G`, `albumen archive --synthetic-size 50G --eta-for 1T --reserve 0`):

| Item | Result |
|---|---|
| size | 53,687,091,200 bytes in one file, STREAM.bin, size confirmed on the share at 11:20 PT |
| exit code | 0 |
| copied, stored, mismatches, partials | 1, 1, 0, 0 |
| wall time | 4,609 s (09:52:02 to 11:08:51 PT) |
| throughput, whole run | 11.11 MiB/s, which is 26 h 13 min per TiB (albumen's `eta: 26h 13m`) |
| throughput, write phase | about 44 MiB/s (partial 5.91 GB at 09:54:37, 39.61 GB at 10:06:48), complete by 10:16:55. That is about 6.6 h per TiB for the write alone |
| verification | albumen's own SHA-256 checks, mismatches 0. This synthetic mode writes no SHA256SUMS file, so there was no separate checksum run |
| Atlas rx_bytes before, 09:52:00 | eno1 38,132; wlx90de8032be9f 2,485,138,884 |
| Atlas rx_bytes 09:54:33 | eno1 41,460 (+3,328); wlx90de8032be9f 8,246,145,939 (+5,761,007,055 in 153 s) |
| Atlas rx_bytes after | not recorded: from 11:20 PT `ssh atlas-wifi` from the garage PC timed out during the banner exchange on every try for about 7 minutes, and a port 22 probe from the Mac got no banner either. Ping and the SMB mount on the Mac kept working. Nothing was changed on Atlas |

The path is proved by the before and 09:54:33 samples (Wi-Fi +5.76 GB, wired port +3,328 bytes) and by the 6b counters above. The final delta for the whole 50 GiB is missing for that reason.

Time per TiB reads two ways because the whole-run figure includes the read-back of the 50 GiB after the write. The write-phase number is from two samples of the partial's size, so it is an estimate.

### What changed in the code for macOS

The macOS build of the archive copy stopped on an SMB share three times before 094929 passed. Each stop is a call the filesystem answers with "operation not supported":

1. `File::sync_all` on macOS is `fcntl(F_FULLFSYNC)`. A share refuses it, so the first log line (archive.jsonl) failed. `dest::sync_file` now falls back to plain `fsync` for that one answer (errno 45 or 25), through `albumen_win::fsync`, which uses rustix without unsafe code. It warns once. Any other error is still an error.
2. `fs::hard_link` in `publish_noreplace` fails on the share the same way, so every first file stopped. For that answer it now refuses when the target name exists and otherwise renames the partial onto it (`publish_by_rename`). That is two steps instead of one, which is fine for the single writer an archive destination has. The first attempt that hit this was run 094630.
3. Run 094238 was the first stop, in item 1.

Tests that passed after the change:
- `cargo test -p albumen-ingest --lib` on the Linux box: 144 passed, 0 failed.
- `cargo test -p albumen-ingest --lib dest::` on the Mac mini: 43 passed, 0 failed.
- `cargo test -p albumen-ingest --lib archive` on the Mac mini: 6 passed, 0 failed.
- New tests: `sync_file_flushes_a_file_on_a_local_disk` and `publish_by_rename_refuses_an_existing_name_and_moves_a_new_one`.
- The macOS fallbacks themselves are exercised only by the real share runs above, not by a unit test.
- `cargo clippy -p albumen-ingest -p albumen-win -- -D warnings` is clean on Linux. On macOS it stops on an existing unused import (`PathBuf` in import_dest/volume.rs), which this commit does not touch.

### AppleDouble files

macOS creates a 4,096-byte `._<name>` file beside each file and folder it creates on this share, because the share does not store macOS metadata natively. There are 41 on the share now. They are not copies of anything in the archive, and the scripts' partial check sees `._.name.albumen-partial-*` while a copy is in flight. They look like a macOS client side effect rather than something albumen writes; I did not trace which layer creates them.

## Reruns

- Mac mini, 6b: `SMBUSER=<user> SMBPW=<password> ~/albumen/runs/atlas-check/run6b.sh` (it remounts through `mount.sh`; the credentials are in /root/albumen-credentials.env on Atlas as ALBUMEN_SMB_USER and ALBUMEN_SMB_PASSWORD, and must not be printed).
- Mac mini, 7b: `nohup caffeinate -i ~/albumen/runs/atlas-check/run7.sh 50G > ~/albumen/runs/atlas-check/run7-console.log 2>&1 &` (needs the mount from `mount.sh`). About 77 minutes.
- Before either run, take Atlas's counters: `ssh atlas-wifi 'cat /sys/class/net/eno1/statistics/rx_bytes /sys/class/net/wlx90de8032be9f/statistics/rx_bytes'` from the garage PC, and again afterwards.
- The scripts are in this folder as `mac-run6b.sh`, `mac-run7.sh`, `mac-mount.sh`, `gen_src.py` and `tool.py`. On the Mac they sit in `~/albumen/runs/atlas-check/` as `run6b.sh`, `run7.sh`, `mount.sh`, `gen_src.py` and `tool.py`, next to a build of this branch in `repo/` (target dir `target/`).

## Left on the share (synthetic, nothing deleted)

readiness-drop-20261215T074312, readiness-kill-20261215T071103, readiness-kill-20261215T071226, readiness-kill-20261215T073948, readiness-lowspace-20261215T073948 (empty), readiness-pathproof-20261215T083406, readiness-probe-small, readiness-probe-small2, readiness-rawspeed, readiness-throughput-20261215T074612 (the stopped 10.08 GiB garage PC partial), and from the Mac mini: readiness-mac-drop-20261215T094238, -094630 and -094742 (stopped or invalid attempts), readiness-mac-drop-20261215T094929 (the passing run), readiness-mac-throughput-20261215T095202 (53.69 GB).
