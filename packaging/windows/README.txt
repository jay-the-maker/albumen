Albumen

Open albumen-desktop.exe. Albumen listens on 127.0.0.1 and opens the page in your browser. A second launch opens that same page. The first time, choose your photo folder. Albumen stores that choice in its data folder and opens the same folder after an update. Change the folder from Settings. The photo folder stays as it is.

Install-Albumen.cmd copies the programs to %LOCALAPPDATA%\albumen\bin and creates a Start menu shortcut named Albumen for your account. It does not ask for an administrator.

Uninstall-Albumen.cmd removes the programs and that shortcut. It asks before it removes Albumen's data folder. Your photos stay where they are.

albumen.exe is the command line. With no arguments it opens the same page and keeps a console for messages.

SHA256SUMS lists the programs in this folder. Check it with:

  certutil -hashfile albumen-desktop.exe SHA256
