# Back up a library to storage you already have

`albumen archive` copies a folder of originals onto a destination you choose. The source is opened read-only. The copy is bit-exact, and each stored file is read back and checked with SHA-256.

The default layout is `YYYY/YYYY-MM-DD/<original name>`. A still, its Live Photo movie, and its sidecars share the date of the primary file in that folder. Identical bytes are stored once. Every source path and original name for that hash is written to `SHA256SUMS.sources.jsonl` and `duplicates.jsonl`, so another name can be reconstructed. Dot-files, AppleDouble `._*` names, zero-byte files, and partial or temp names are skipped. Each skip is a line in `archive.jsonl` with a reason.

A missing capture day uses the `_undated` folder. The day comes from metadata, then from a `YYYY-MM-DD` or `YYYYMMDD` date at the start of the file name. A video that stores UTC is shifted into the local zone. `--timezone -07:00` or `--timezone Z` sets that zone. File mtime is not the capture day.

A text file is copied. Dot-files, AppleDouble names, zero-byte files, and partial names such as `.part` and `.crdownload` are skipped. A second file whose name matches an existing one aside from case or Unicode form, and whose bytes differ, is stored as `name_1.ext`.

## Dry run

Dry run only reads the source. It prints how many files would be stored, how many are duplicates, what was skipped, and a per-year byte count.

```
albumen archive --source ~/Pictures --dest /mnt/photos --dry-run
```

## A mounted share

A mounted SMB or NFS share is a directory. Point `--dest` at the mount.

```
albumen archive --source ~/Pictures --dest /mnt/photos
```

Run the same command with `--resume` after a dropped connection. Files that are already verified stay in place. A second resume copies nothing new.

## S3-compatible storage

The URL is the bucket and prefix. The endpoint and keys come from the environment, and they are not printed.

```
export ALBUMEN_S3_ENDPOINT=https://s3.example
export ALBUMEN_S3_ACCESS_KEY=your-access-key
export ALBUMEN_S3_SECRET_KEY=your-secret-key
export ALBUMEN_S3_REGION=garage
export ALBUMEN_S3_ADDRESSING=path
albumen archive --source ~/Pictures --dest s3://bucket/library
```

`ALBUMEN_S3_REGION` is the region used to sign requests. A region other than `us-east-1` is also sent when Albumen creates the bucket. `ALBUMEN_S3_ADDRESSING=path` is the default: the bucket is part of the path, which is how Garage and other custom endpoints expect it. `virtual` uses a virtual-hosted bucket name.

## An SMB share reached by rclone

When the share is not mounted, the URL is `smb://host/share`. The password stays in the environment.

```
export ALBUMEN_SMB_USER=your-user
export ALBUMEN_SMB_PASS=your-password
albumen archive --source ~/Pictures --dest smb://nas.example/photos
```

## Check the copy

From the destination root:

```
sha256sum -c SHA256SUMS
```

`SHA256SUMS` is the two-space form that command reads. A mismatch names both hashes.

## Options

`--layout` replaces the directory pattern. `{YYYY}`, `{YYYY-MM-DD}`, `{YYYYMMDD}`, and `{category}` are tokens. The original file name is added after the pattern.

`--dedupe content` is the default. `same-name` skips a file only when that folder already holds the same name and the same bytes. `none` does not look across names.

`--zero-byte skip` is the default. `--zero-byte copy` stores empty files.

`--collision chrono` is the default and uses `name_1.ext`. `--collision albumen` uses `name__2.ext`. An existing file is never replaced.

`--reserve 1G` is the free space left on a directory destination. The copy stops with `not enough space` rather than filling the volume. A destination that cannot be opened is `share not reachable`.

`--preset chronoframe` selects the legacy layout `YYYY/YYYYMMDD/{category}/<name>`.

`--synthetic-size 50G --eta-for 14.6T` copies one generated stream and prints a rate and an extrapolated time. It is a measurement, not a library copy. `--eta-for` on a real copy uses that total for the final ETA.

## Readiness

`scripts/atlas-readiness.sh` prints one line for each of eight checks: `PASS`, `FAIL`, or `NOT-RUN`, with the measured file count, mismatches, duplicates, errata skipped, MiB/s, ETA, and rerun copy count. It exits 0 when items 1–7 all pass. The destination is `--dest`, `ALBUMEN_DEST`, a mounted path in `ALBUMEN_TEST_SMB_PATH`, or `s3://` from `ALBUMEN_TEST_S3_ENDPOINT`, `ALBUMEN_TEST_S3_BUCKET`, `ALBUMEN_TEST_S3_ACCESS_KEY`, `ALBUMEN_TEST_S3_SECRET_KEY`, `ALBUMEN_S3_REGION`, and `ALBUMEN_S3_ADDRESSING`. Nothing in the script names a host, a share, or a bucket.

```
scripts/atlas-readiness.sh --dest /mnt/photos --results ./atlas-results
```

Item 1 runs when `ALBUMEN_PARITY_REFERENCE_CMD` is set. Item 8 runs when `--pilot --pilot-source <dir>` is set. `scripts/generate-archive-corpus.sh` writes the synthetic tree the coverage check reads.
