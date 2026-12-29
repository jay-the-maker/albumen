# iPhone speed baseline

This page describes how Albumen measures iPhone browsing speed for requirement R10. All targets here are **proposed**. R10 has no approved numeric target yet.

## Run it

On a Mac with Xcode, Rust, Python 3 and ffmpeg already available:

    bash scripts/measure-ios-speed.sh -n 5

Each run writes `results.json`, `results.csv`, test logs and screenshots to a new folder under `~/albumen/runs/ios-speed/` (or `ALBUMEN_RUNS`). Pass `--help` for other options. `--simulator <udid>` selects an existing simulator, and `--port` changes the server port (default 63220). `--clean-data` removes the generated library and caches after the run and keeps the results.

The harness waits while another Xcode build, Cargo build or requirements gate is running. If another one starts during a measurement, that sample is discarded and repeated, up to three attempts.

## Method

1. Generate 10,000 distinct 1280 × 960 JPEG files from generated gradients, stored 100 files per folder. The generated files have no EXIF capture date, so the app shows them as undated. Build an optimized `albumen-mcp`, the iPhone app and the UI test. Scan the library with `--scan-stream`, then serve it with `albumen-mcp --serve-lan`.
2. Use a dedicated simulator named "Albumen Speed Baseline". The first run creates it with the same model and iOS version as "Albumen 15 Pro" when that simulator exists. A dedicated simulator keeps the shared test simulator's app and data unchanged and keeps other photos out of the test.
3. Pair the app using a separate phone data folder. An unmeasured warm-up launch waits until the phone has saved the library and all grid previews. Then the app quits.
4. Before each measured run, remove only the screen-preview records from the isolated phone data, keeping all grid previews. Launch the app again and record the first grid tile that shows a decoded thumbnail. Open three different photos from the Photos grid, then reopen the first one, closing the viewer after each photo. The server may still have a screen preview it built during an earlier run.
5. Scroll the Photos grid with three fast upward swipes and one second for deceleration. XCTest measures this with `XCTOSSignpostMetric.scrollDecelerationMetric` and `XCTClockMetric`. XCTest performs one warm-up pass that is discarded.

The app records timing only when `ALBUMEN_SPEED_LOG` is set, and writes os_signpost intervals named `FirstGrid` and `OpenPhoto`. End points are taken on the second display update after the image view appears, as an estimate of when the image reached the screen. The measurement does not change which images the app loads: browsing still uses thumbnails and sidecars built by the server.

| Result | Meaning |
| --- | --- |
| `first_grid_ms` | From just before XCTest launches the app to the first grid thumbnail. Includes XCTest launch overhead. |
| `process_to_first_grid_ms` | From the app process start to the same first grid thumbnail. |
| `open_photo_ms` | From the thumbnail's tap action to the screen-resolution photo in the viewer, when the phone does not have that photo's screen preview saved. |
| `open_photo_cached_ms` | The same interval when reopening the first photo. |
| `open_photo_test_ms` | Time observed by the UI test, from just before the tap until it reads the app's completion record. |
| `scroll_fps`, `scroll_frame_p95_ms` | CADisplayLink updates during the measured scrolling window, including the one-second pause. |
| `scroll_hitches`, `scroll_hitch_time_ratio` | A frame is a hitch when its interval exceeds 1.5 times the expected interval. The ratio is the extra time of those frames in milliseconds per second of scrolling. |
| `xctest: …` | Metrics XCTest reported for the scrolling window. |

The median is the middle value (the mean of the two middle values for an even count). p95 is the nearest-rank percentile. Open-photo samples pool three photos per run. With five runs and one value per run, p95 is the largest of the five values.

## Baseline

Measured on 2026-12-28 with `bash scripts/measure-ios-speed.sh -n 5 --clean-data`, against 10,000 generated photos. All 5 runs completed and none were discarded. The simulator was an iPhone 15 Pro running iOS 27.2, on an Apple M4 Pro Mac with macOS 27.2.1 and Xcode 27.3. The iPhone app was a Debug build and the library server was a release build, connected over loopback.

| Metric | Unit | Samples | Median | p95 |
| --- | --- | ---: | ---: | ---: |
| `first_grid_ms` | ms | 5 | 2674.42 | 2970.06 |
| `process_to_first_grid_ms` | ms | 5 | 2670.06 | 2956.49 |
| `open_photo_ms` | ms | 15 | 99.59 | 244.22 |
| `open_photo_cached_ms` | ms | 5 | 50.30 | 66.03 |
| `open_photo_test_ms` | ms | 15 | 682.05 | 822.17 |
| `scroll_fps` | fps | 5 | 60.00 | 60.00 |
| `scroll_frame_p95_ms` | ms | 5 | 16.67 | 16.67 |
| `scroll_frames` | count | 5 | 536.00 | 540.00 |
| `scroll_hitches` | count | 5 | 0.00 | 2.00 |
| `scroll_hitch_ms` | ms | 5 | 0.00 | 36.78 |
| `scroll_hitch_time_ratio` | ms/s | 5 | 0.00 | 4.11 |
| `XCTest scroll deceleration duration` | s | 5 | 1.90 | 1.99 |
| `XCTest clock for the scrolling window` | s | 5 | 8.81 | 8.86 |

All 20 photo openings showed a 1280 × 960 image. The screenshots from the first run show the opened photo and a scrolled grid with its thumbnails filled. The synthetic library was checked before and after the run and was unchanged.

XCTest reported the scroll deceleration duration on this simulator, but no XCTest hitch values, so hitch counts come from CADisplayLink. The first-grid time ends when the first thumbnail appears, not when every visible tile is filled. The 15 initial openings used four different photos near the top of the Photos grid. Some of those photos had already been requested from the server in an earlier run, although the phone's saved screen previews were cleared before every run.

These results describe a simulator with simple generated images and a local server. Physical iPhones, camera photos, larger libraries and network storage need their own measurements before adopting targets.

## Proposed R10 targets

**Proposed, not approved.** These initial targets apply to the same simulator setup and the same command, assessed at p95 (except frames per second, assessed at the minimum recorded run). Requirement R10 remains open until targets are approved.

| Metric | Proposed target |
| --- | --- |
| `process_to_first_grid_ms` | ≤ 3,500 ms |
| `open_photo_ms` | ≤ 300 ms |
| `open_photo_cached_ms` | ≤ 100 ms |
| `scroll_fps` | ≥ 55 fps |
| `scroll_frame_p95_ms` | ≤ 20 ms |
| `scroll_hitch_time_ratio` | ≤ 10 ms/s |

The launch and opening targets leave headroom above the measured baseline. The scrolling targets keep motion close to the simulator's 60 Hz refresh rate. The UI test's own opening time includes the cost of injecting a tap and polling, so it is recorded for reference rather than used as a target.

## When to run it

Generating a library and building every preview takes several minutes, and timings depend on the Mac. Run the full measurement as a **separate nightly check**, when the Mac is otherwise idle:

    bash scripts/measure-ios-speed.sh -n 5 --clean-data

The full measurement is not part of `scripts/requirements-gate.sh`. The gate runs the quick analysis self-test, `python3 -B scripts/measure-ios-speed.py --self-test`, and keeps its existing checks that the grid reads saved thumbnails.
