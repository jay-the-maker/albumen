# Albumen on Synology DSM

Container Manager runs the same images Unraid and TrueNAS use. Originals stay in the photo share. Albumen state stays in the docker folders.

## One-paste project

1. In File Station, create `/volume1/photo`, `/volume1/docker/albumen`, and `/volume1/docker/albumen-receive` if they are not already there. Point `/volume1/photo` at the shared folder that already holds the photos when that is the library.
2. Open **Container Manager → Project → Create**.
3. Set the project name to `albumen`.
4. Paste [`docker-compose.yml`](docker-compose.yml) as the source.
5. Start the project.

The library page is `http://<synology-address>:47820/`. A camera talks to WebDAV on port 8080 as user `camera`. When `ALBUMEN_RECEIVE_PASSWORD` is unset, the receive container writes a password to `/volume1/docker/albumen-receive/receive-password` on first start.

Browse mounts `/volume1/photo` at `/library` read-only. Receive mounts the same share writable and stores each verified original in `YYYY/YYYY-MM-DD/`. An existing original stays in place.

The photo folder needs to be readable by uid 10001 for browse, and writable by uid 10001 for receive.
