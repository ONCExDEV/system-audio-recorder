#!/bin/sh
# Starts the real Mac app, looks at its window and stops it again.
# Recording itself needs a person who clicks "Allow", so it is only tried.
# Usage: macos.sh <app> <folder for screenshots>
set -eu
bin="$1/Contents/MacOS/SystemAudioRecorder"
mkdir -p "$2"
out=$2
fail() { echo "FAILED: $*"; cat "$out/app.log" 2> /dev/null; exit 1; }
settings="$HOME/Library/Application Support/SystemAudioRecorder"
rec="$HOME/Music/SAR test"
mkdir -p "$settings" "$rec"
printf 'folder=%s\nformat=flac\n' "$rec" > "$settings/settings.ini"

file "$bin"
"$bin" --version
plutil -lint "$1/Contents/Info.plist"

"$bin" > "$out/app.log" 2>&1 &
app=$!
sleep 5
kill -0 $app || fail "the app stopped by itself"
screencapture -x "$out/1-home.png" || echo "no screenshot allowed here"

# A second launch hands its file over and leaves right away.
afconvert -f WAVE -d LEI16@48000 -c 2 /System/Library/Sounds/Submarine.aiff "$rec/Submarine.wav"
"$bin" "$rec/Submarine.wav"
sleep 2
screencapture -x "$out/2-trim.png" || true
kill -0 $app || fail "opening a file stopped the app"
ps -o rss=,time= -p $app | awk '{ print "memory " int($1 / 1024) " MB, processor time " $2 }'

kill -TERM $app
wait $app || fail "quitting gave an error"
echo "ok: starts, opens a file and quits"

echo "--- Recording (allowed to fail here)"
( "$bin" --record 2 "$out/try.wav" & p=$!; ( sleep 25; kill $p 2> /dev/null ) & wait $p ) || true
[ -e "$out/try.wav" ] && afinfo "$out/try.wav" | grep -i duration || echo "no recording possible on this machine"
