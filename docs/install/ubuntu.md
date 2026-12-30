# Install Albumen on Ubuntu

Install the downloaded package:

\`\`\`
sudo apt install ./albumen_<version>_<arch>.deb
\`\`\`

The install creates the \`albumen\` service user and enables the library server
and the weekly scrub timer.

## Choose the photo folder

Set \`ALBUMEN_LIBRARY\` in \`/etc/albumen/albumen.env\` to the folder to serve,
then restart the service:

\`\`\`
sudoedit /etc/albumen/albumen.env
sudo systemctl restart albumen
\`\`\`

The photo folder is only read. Albumen keeps its catalog, thumbnails, and
pairing records in \`/var/lib/albumen\`.

## Choose where backups are saved

Installing or updating Albumen does not choose an archive folder. To choose one
from the command line, run the command as the \`albumen\` user. The folder must
already exist and be writable by that user, and it must be outside the photo
library and outside \`/var/lib/albumen\`.

\`\`\`
sudo -u albumen env ALBUMEN_HOME=/var/lib/albumen albumen-mcp archive set /srv/albumen/archive
sudo -u albumen env ALBUMEN_HOME=/var/lib/albumen albumen-mcp archive show
sudo -u albumen env ALBUMEN_HOME=/var/lib/albumen albumen-mcp archive off
\`\`\`

The same setting appears in Devices & Roles on paired devices and applies to
the next request without restarting the server. \`archive off\` stops new backups
and keeps the files already saved. The setting is stored in \`/var/lib/albumen\`
and survives package updates.

\`ALBUMEN_HOME\` selects Albumen's data folder, as it does for \`--pair-link\`;
without it, the command uses the current user's default data folder.
\`archive set\` checks the folder against \`ALBUMEN_LIBRARY\`, \`--library\`, the
library recorded by the server, and, for the Ubuntu service, \`/etc/albumen/albumen.env\`.

The Ubuntu service can write only to its data folder unless you allow the
archive folder. To allow one archive folder, run \`sudo systemctl edit albumen\`
and add:

\`\`\`
[Service]
ReadWritePaths=/srv/albumen/archive
\`\`\`

Then run \`sudo systemctl restart albumen\`. The photo library itself stays
read-only for Albumen.
