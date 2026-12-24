#!/bin/sh
# Turns a built program into "System Audio Recorder.app".
# Usage: res/macos/bundle.sh <program> <output folder>
set -eu

program=$1
app="$2/System Audio Recorder.app"
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$program" "$app/Contents/MacOS/SystemAudioRecorder"
sed "s/VERSION/$version/" "$root/res/macos/Info.plist" > "$app/Contents/Info.plist"

icons=$(mktemp -d)/app.iconset
mkdir "$icons"
for size in 16 32 128 256; do
    sips -z $size $size "$root/docs/logo.png" --out "$icons/icon_${size}x${size}.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/app.icns"

# Signed on the spot, without an Apple account. macOS needs some signature
# to remember that the user allowed recording.
codesign --force --sign - "$app"
