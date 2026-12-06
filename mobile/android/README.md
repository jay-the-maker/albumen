# Android

`app` is the library. You save the address of your Albumen instance once, in app storage. The app reads that address only. `GET /api/events` is one page of events, and the grid asks for `next_cursor` as you scroll. `GET /preview` is the picture. Tap a thumbnail to see it. The screen is black, white, and grey, with square corners.

`albumen gui` listens on 127.0.0.1 and answers a Host of `localhost` or `127.0.0.1`. Save `http://127.0.0.1:<port>` when the phone reaches that port, including an emulator whose host loopback is the computer. The app does not call any other address, and it does not follow a redirect. Events open onto that event's pictures, and a picture opens on the black viewer. `scripts/check-android-library-shots.py` reads those three screenshots and checks that they stay grey, with square tiles.

`backup` is the camera-roll library. `host` is the activity the emulator job opens: it requests permission, shows backup status, and enqueues the worker. `app` enqueues that same worker from Backup. A copy counts when `X-Albumen-Sha256` matches the bytes copied from the camera roll. The photo stays on the phone. The path is [docs/mobile-android-backup.md](../../docs/mobile-android-backup.md).

`CameraRoll` opens each MediaStore image and video with `MediaStore.setRequireOriginal` and `ContentResolver.openFileDescriptor` in mode `"r"`. That is the original, including a motion photo's embedded video and its GPS, when the host holds `ACCESS_MEDIA_LOCATION`. If location is denied, the backup does not read the roll. The library has no Activity. `HostActivity` requests the permissions, enqueues only when images, video, and location are granted, and shows every failure the worker records. The receiver password is stored in the Keystore and is not part of the permission request or the WorkManager input.

The first WorkManager job runs on a network and is aimed at a verified copy within 5 minutes of setup. Later jobs run while the phone is idle, charging, and on a network. An upload counts when `X-Albumen-Sha256` matches the SHA-256 of the bytes copied into the app cache. A mismatch is retried. The worker deletes that cache file. It does not delete or update the MediaStore row. The debug APK is not published to a store.

```bash
scripts/android-ci.sh
```

The script installs command-line tools `13114758` and Gradle `8.11.1` after checking their SHA-256 sums, then runs `:backup:testDebugUnitTest`, `:host:testDebugUnitTest`, `:host:assembleDebug`, `:app:testDebugUnitTest`, and `:app:assembleDebug`. CI boots an API 30 emulator with KVM and runs `scripts/android-emulator-connected.sh`. That run includes the host test that times the first verified backup and checks that a down receiver and a SHA-256 mismatch show on the status screen and as a notification. `scripts/android-emulator-ci.sh` is the same test on a local machine that has KVM.
