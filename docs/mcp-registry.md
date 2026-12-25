# MCP registry

`server.json` at the repository root is the official MCP Registry metadata for `io.github.jay-the-maker/albumen`. It is checked against `https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json`. The description is the tagline and is under the schema's 100-character limit. It does not claim a catalog, a hosted library, or a delete tool.

The package is the OCI image `ghcr.io/jay-the-maker/albumen-mcp:0.1.1`, transport stdio. The image entrypoint is `albumen-mcp --library /library`. Search and browse read that directory. Export and upload are off unless the client appends `--enable-export` or `--enable-upload`. Those tools still return a plan and write nothing unless the process was also started with `--apply` or `--execute`.

The default registry mount is `type=bind,src={library_path},dst=/library,readonly`. That mount is the library of originals. It refuses create, modify, rename, and delete. Opt-in export and upload do not make it writable. When a writable directory is needed, it is a separate optional mount: `type=bind,src={destination_path},dst=/destination`. `/destination` is not the library of originals.

`--enable-export` and `--enable-upload` require `--destination`. The process refuses to start when that directory is missing, when it is the library, when it is inside the library, or when it is the same mount as the library. A second mount of the same directory is the same mount. Another directory on the same disk is not. Local export writes only on `--destination`. An `s3://` export does not. Upload copies into `--destination` and does not write the library.

`.github/workflows/publish-mcp.yml` is the publish path. Do not publish by hand.

`glama.json` records the Glama maintainer. It is not a submission. Smithery, PulseMCP, mcp.so, and the `modelcontextprotocol/servers` list are not submitted from this repository.

## Tools

These are the tools in `mcp/src/tools.rs`:

| Tool | When it is offered | What it does |
| --- | --- | --- |
| `search` | always | Read files and XMP/AAE sidecars. Filter on path, capture date, camera, lens, GPS box, keyword, caption. |
| `browse` | always | List files under an optional relative prefix. Reads only. |
| `thumbnail` | always | Return a small JPEG preview of one library JPEG. Reads the original only; previews are cached outside the library. |
| `export` | `--enable-export` | `copy_verify` the library to a directory on `--destination`, or to an `s3://` prefix, when the process was started with `--apply` or `--execute`. Otherwise it returns a plan. Does not overwrite. Does not modify the library. A path on the library mount is refused. |
| `upload` | `--enable-upload` | `copy_verify` a file and its discovered sidecars and pairs into `--destination` when the process was started with `--apply` or `--execute`. Otherwise it returns a plan. Does not modify the library or the source. |
| `library_events` | always | Events with saved renames, merges, splits, moves, and order applied. Reads the data folder. |
| `library_albums` | always | User albums and imported albums. Reads the data folder. |
| `library_flags` | always | Flags, ratings, and favorites. Reads the data folder. |
| `library_smart_albums` | always | Smart album rules. Reads the data folder. |
| `library_smart_matches` | always | Photos that match one smart album. Reads the data folder. |
| `library_places` | always | Places from the saved catalog and geo cache. Reads the data folder. |
| `library_people` | always | People and pet albums. Reads the data folder. |
| `library_media_types` | always | Media type counts, and one collection when `media_type` is set. Reads the data folder. |
| `organize_create_album` | `--enable-organize` | Creates a user album in the data folder when `--apply` or `--execute` is set. Otherwise a plan. Photo files stay. |
| `organize_add_photos` | `--enable-organize` | Adds paths to a user album in the data folder when `--apply` or `--execute` is set. Otherwise a plan. |
| `organize_drop_photos` | `--enable-organize` | Drops paths from a user album in the data folder when `--apply` or `--execute` is set. Otherwise a plan. Photo files stay. |
| `organize_set_mark` | `--enable-organize` | Stores a flag, rating, or favorite in the data folder when `--apply` or `--execute` is set. Otherwise a plan. |
| `organize_create_smart_album` | `--enable-organize` | Saves a smart album rule in the data folder when `--apply` or `--execute` is set. Otherwise a plan. |
| `organize_rename_event` | `--enable-organize` | Renames an event in the data folder when `--apply` or `--execute` is set. Otherwise a plan. |

`delete`, `remove`, `unlink`, `move`, `move_verified`, `quarantine`, and `copy_verify_quarantine` are refused.

The crate stays `publish = false`. There is no crates.io release. The registry package is the container, not Cargo.
