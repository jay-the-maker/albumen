# Previews that live on the phone

The phone keeps its own small grid previews, so browsing never waits on the network. This page describes the format, the endpoints and the limits. Previews are a copy for browsing. Originals stay where they are and open on demand.

## On the Mac (the library server)

- `albumen-mcp` builds one small grid preview per photo or video: 200 px on the longest edge, JPEG quality 70, orientation applied. The size is about 8 KB. A library of 344,585 photos comes to about 2.7 GB.
- Previews are named by the first 128 bits of the SHA-256 of their bytes and live in Albumen's data folder: `<data folder>/previews/grid/<hh>/<hash>.jpg`. An index at `<data folder>/previews/grid.sqlite` lists library path, modified time, size and hash. Nothing is written inside the library, and a data folder inside the library is refused.
- The builder reads each original read-only at low priority. It records a note when it cannot decode a file, so the file is not tried again until it changes. JPEG decodes everywhere. HEIC, PNG, RAW and video use `sips`, `ffmpeg` or `qlmanage` when the machine has them.
- `ALBUMEN_PREVIEWS=0` turns the builder off. `ALBUMEN_PREVIEW_THREADS` sets the worker count.

## Endpoints (paired phones only)

- `GET /v1/previews/pack?after=<seq>&limit=<n>`: previews added or changed after `seq`, as a JSON line, the JPEG bytes and a newline, repeated. A pack holds at most 6 MB. Headers: `X-Albumen-Cursor`, `X-Albumen-Done`, `X-Albumen-Last`, `X-Albumen-Target`, `X-Albumen-Built`, `X-Albumen-Skipped`.
- `GET /v1/previews/blob?path=<library path>`: one preview, with its hash as the ETag.
- `GET /v1/previews/geo`: tab-separated `lat lon path` rows with an ETag, so Places works from the phone's own copy.

## On the phone

- `PreviewStore` is a SQLite file and hash-named files under `<data folder>/previews/`, excluded from backup. A pack and its cursor are saved in one transaction, so an interrupted sync resumes where it stopped.
- Every preview's hash is checked before it is saved. A cursor ahead of the Mac's last sequence means the Mac rebuilt its index, so the phone starts again from 0 and keeps what it has.
- Browse screens read only from the store. A missing preview shows a quiet placeholder and is fetched once, then shown. The phone never makes a preview from an original.
- Settings shows the space used and the device's free space. The person sets the size limit with a slider or by typing a number of GB, from 1 GB up to the device's free space plus the space its saved previews already use (4 GB by default). Earlier saved limits carry over unchanged. At the limit syncing pauses. Lowering the limit removes the least recently shown previews first.
- Settings also shows how many previews were made again this launch. The phone makes none, so a relaunch shows 0.

## Device ids

Each Mac has a stable device id saved in its data folder. A saved id that is not a plausible id is replaced once, the old one is remembered, and Bonjour announces it as `legacy=`, so paired phones move to the new id without pairing again.
