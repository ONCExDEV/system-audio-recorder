#!/bin/sh
# Starts the real Mac app, looks at its window, stops it again and records
# a tone in every format.
# Usage: macos.sh <app> <folder for screenshots>
set -eu
bin="$1/Contents/MacOS/SystemAudioRecorder"
mkdir -p "$2"
out=$2
fail() { echo "FAILED: $*"; cat "$out/app.log" 2> /dev/null; exit 1; }
settings="$HOME/Library/Application Support/SystemAudioRecorder"
rec="$HOME/Music/SAR test"
mkdir -p "$settings" "$rec"
printf 'folder=%s\nformat=flac\nshortcut_asked=1\n' "$rec" > "$settings/settings.ini"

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

rm "$settings/settings.ini"
"$bin" >> "$out/app.log" 2>&1 &
app=$!
sleep 4
screencapture -x "$out/3-welcome.png" || true
kill -TERM $app
wait $app || fail "quitting the welcome screen gave an error"
echo "ok: welcome screen"

echo "--- Recording"
# Nobody can click "Allow" on this throwaway test machine, so give the same
# permission in advance to whatever may already use its microphone.
for db in "$HOME/Library/Application Support/com.apple.TCC/TCC.db" "/Library/Application Support/com.apple.TCC/TCC.db"; do
    sudo sqlite3 "$db" "CREATE TEMP TABLE t AS SELECT * FROM access WHERE service = 'kTCCServiceMicrophone';
        UPDATE t SET service = 'kTCCServiceAudioCapture', auth_value = 2;
        INSERT OR REPLACE INTO access SELECT * FROM t;
        SELECT 'allowed: ' || client FROM access WHERE service = 'kTCCServiceAudioCapture';" || echo "could not change $db"
done
system_profiler SPAudioDataType
python3 - "$out/tone.wav" << 'PY'
import math, struct, sys, wave
w = wave.open(sys.argv[1], "wb")
w.setnchannels(2), w.setsampwidth(2), w.setframerate(48000)
w.writeframes(b"".join(struct.pack("<hh", *[int(6000 * math.sin(i * math.tau / 48))] * 2) for i in range(48000 * 60)))
PY
afplay "$out/tone.wav" &
player=$!
sleep 1
for x in wav flac mp3 m4a; do
    "$bin" --record 3 "$out/rec.$x" & p=$!
    ( sleep 20; kill -KILL $p 2> /dev/null ) &
    wait $p || fail "$x: recording gave an error"
    afconvert -f WAVE -d LEI16@48000 "$out/rec.$x" "$out/check.wav" || fail "$x does not decode"
    python3 - "$out/check.wav" "$x" << 'PY' || fail "$x is not what was played"
import math, struct, sys, wave
w = wave.open(sys.argv[1])
n, ch = w.getnframes(), w.getnchannels()
a = struct.unpack("<%dh" % (n * ch), w.readframes(n))[::ch]
def level(hz, a):
    c, s = (sum(v * f(i * math.tau * hz / 48000) for i, v in enumerate(a)) for f in (math.cos, math.sin))
    return 2 * math.hypot(c, s) / len(a)
mid = a[n // 2:n // 2 + 4800]
print("%s: %.2f s, tone %.0f, other pitch %.0f, peak %d" % (sys.argv[2], n / 48000, level(1000, mid), level(3000, mid), max(map(abs, a))))
sys.exit(not (2.9 < n / 48000 < 3.4 and level(1000, mid) > 5000 and level(3000, mid) < 60))
PY
done
kill $player
echo "ALL OK"
rm -f "$out/tone.wav" "$out/check.wav"
