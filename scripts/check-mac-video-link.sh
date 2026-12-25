#!/usr/bin/env bash
# Fail when the Mac app does not link AVKit.
#
# SwiftUI's VideoPlayer lives in the _AVKit_SwiftUI overlay. That overlay finds
# its superclass AVPlayerView by name at runtime. If AVKit is not linked, the
# lookup fails and the app aborts the moment a video opens. On 2026-12-15 the
# Mac app crashed this way when a video was played.
#
#   scripts/check-mac-video-link.sh path/to/AlbumenMac.app
set -euo pipefail

APP="${1:-}"
if [[ -z "$APP" || ! -d "$APP" ]]; then
  echo "usage: scripts/check-mac-video-link.sh path/to/AlbumenMac.app" >&2
  exit 2
fi

linked=0
for binary in "$APP"/Contents/MacOS/*; do
  [[ -f "$binary" && -x "$binary" ]] || continue
  if otool -L "$binary" 2>/dev/null | grep -q "/AVKit.framework/"; then
    linked=1
    break
  fi
done

if [[ "$linked" -ne 1 ]]; then
  echo "AVKit is not linked into $APP. Playing a video would crash the Mac app." >&2
  exit 1
fi
echo "AVKit is linked into $APP."
