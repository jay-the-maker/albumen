# Diagnostics

Albumen keeps a short activity log on this computer so a person can see what a job is doing. The log is JSON lines in the data folder, under `diagnostics/activity.jsonl`. When that file passes 256 KiB, Albumen renames it to `activity.jsonl.1` and starts a new file. One previous file is the cap.

The Diagnostics page shows:

- the current job
- how many files that job scanned
- how many files it read per second
- the preview cache size
- how much disk the data folder is using
- recent log lines, including errors and warnings

The same page is in `albumen gui` and in the Mac app. The Mac page lists the current job and the activity lines as time, level, job, and message, newest first. Saving a report writes a JSON file the person chooses. The report can replace the data folder path with `<data>`. The page and the report do not open a network connection.

Albumen does not send telemetry. The optional ONNX Runtime build starts with telemetry turned off.

An agent that wants the same numbers calls `diagnostics`. `redact: true` hides the two paths. The tool writes nothing.
