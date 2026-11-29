#!/bin/bash
# Installs the latest Transcriptor release on macOS:
#   curl -fsSL https://raw.githubusercontent.com/rrretsuf/transcriptor/main/install.sh | bash
# Your transcriptions and settings are never touched; they live outside the app.
set -euo pipefail

RELEASES_URL=https://github.com/rrretsuf/transcriptor/releases/latest

if [ "$(uname)" != Darwin ]; then
    echo "This installer is for macOS. Windows and Linux downloads: $RELEASES_URL"
    exit 1
fi
if [ "$(sw_vers -productVersion | cut -d. -f1)" -lt 13 ]; then
    echo "Transcriptor needs macOS 13 or later. This Mac runs macOS $(sw_vers -productVersion)."
    exit 1
fi

TEMPORARY_DIRECTORY="$(mktemp -d)"
trap 'hdiutil detach "$TEMPORARY_DIRECTORY/mount" -quiet 2>/dev/null || true; rm -rf "$TEMPORARY_DIRECTORY"' EXIT

echo "Downloading Transcriptor…"
curl -fL --progress-bar -o "$TEMPORARY_DIRECTORY/Transcriptor.dmg" "$RELEASES_URL/download/Transcriptor.dmg"
hdiutil attach "$TEMPORARY_DIRECTORY/Transcriptor.dmg" -nobrowse -quiet -mountpoint "$TEMPORARY_DIRECTORY/mount"

pkill -x Transcriptor 2>/dev/null && sleep 0.5 || true
rm -rf /Applications/Transcriptor.app
cp -R "$TEMPORARY_DIRECTORY/mount/Transcriptor.app" /Applications/
open /Applications/Transcriptor.app
echo "Transcriptor is installed in /Applications and running in your menu bar."
