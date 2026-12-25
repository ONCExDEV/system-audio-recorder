#!/bin/sh
# Tests the real program on a virtual screen with a virtual sound card.
# Usage: linux.sh <program> <folder for recordings and screenshots>
set -eu
bin=$(realpath "$1")
mkdir -p "$2"
out=$(realpath "$2")
work=$(mktemp -d)
export HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" XDG_RUNTIME_DIR="$work/run"
rec="$work/recordings"
mkdir -p "$HOME" "$XDG_CONFIG_HOME/system-audio-recorder" "$XDG_DATA_HOME" "$XDG_RUNTIME_DIR" "$rec"
chmod 700 "$XDG_RUNTIME_DIR"

fail() {
    echo "FAILED: $*"
    if [ -n "${app:-}" ]; then
        if kill -0 "$app" 2> /dev/null; then echo "the app is still running"; else
            code=0; wait "$app" || code=$?
            echo "the app ended with code $code"
        fi
        cat "$out/app.log"
        xwininfo -root -tree | head -n 40
        import -window root "$out/failure.png" || true
        timeout 8 strace -f -s 80 -o "$out/strace.txt" "$bin" || echo "traced run ended with $?"
        tail -n 5 "$out/strace.txt"
    fi
    exit 1
}
ok() { echo "ok: $*"; }
seconds() { ffprobe -v error -show_entries format=duration -of csv=p=0 "$1"; }
# within <value> <low> <high>
within() { awk "BEGIN { exit !($1 >= $2 && $1 <= $3) }"; }
# Loudness in dB around one pitch: loudness <file> <hertz> [from second]
loudness() {
    ffmpeg -hide_banner -ss "${3:-0}" -i "$1" -af "bandpass=f=$2:w=20,bandpass=f=$2:w=20,volumedetect" -f null - 2>&1 | sed -n 's/.*mean_volume: \(.*\) dB/\1/p'
}
newest() { ls -t "$rec"/* | head -n 1; }

echo "--- Sound: speakers play 1000 Hz, headphones 2000 Hz, the microphone hears 3000 Hz"
pulseaudio -D --exit-idle-time=-1 --disallow-exit
for s in speakers headphones microphone; do pactl load-module module-null-sink sink_name=$s > /dev/null; done
pactl set-default-sink speakers
pactl set-default-source microphone.monitor
for f in 1000 2000 3000; do ffmpeg -v error -f lavfi -i "sine=frequency=$f:sample_rate=48000:duration=120" -ac 2 "$work/$f.wav"; done
paplay --latency-msec=40 --device=speakers "$work/1000.wav" &
paplay --latency-msec=40 --device=headphones "$work/2000.wav" &
paplay --latency-msec=40 --device=microphone "$work/3000.wav" &
# These virtual outputs prepare up to two seconds ahead until someone asks for
# less, which delays the first recording. Real sound cards correct that.
for s in speakers headphones; do parec --latency-msec=20 -d $s.monitor > /dev/null & done
sleep 3

for x in wav flac mp3; do
    began=$(date +%s%N)
    "$bin" --record 3 "$out/tone.$x" > /dev/null
    took=$((($(date +%s%N) - began) / 1000000))
    [ $took -lt 3700 ] || fail "$x: 3 seconds of recording took $took ms"
    ffmpeg -v error -i "$out/tone.$x" -f null - || fail "$x does not decode"
    within "$(seconds "$out/tone.$x")" 2.9 3.3 || fail "$x lasts $(seconds "$out/tone.$x") s"
    within "$(loudness "$out/tone.$x" 1000)" -40 0 || fail "$x misses the sound: $(loudness "$out/tone.$x" 1000) dB"
    within "$(loudness "$out/tone.$x" 3000)" -200 -55 || fail "$x heard the microphone: $(loudness "$out/tone.$x" 3000) dB"
    ok "$x: $(seconds "$out/tone.$x") s in $took ms, speakers $(loudness "$out/tone.$x" 1000) dB, microphone $(loudness "$out/tone.$x" 3000) dB"
done

"$bin" --record 6 "$out/switch.wav" > /dev/null &
job=$!
sleep 2
pactl set-default-sink headphones
wait $job
within "$(seconds "$out/switch.wav")" 5.8 6.4 || fail "switching: $(seconds "$out/switch.wav") s"
within "$(loudness "$out/switch.wav" 2000 4)" -40 0 || fail "did not follow to the headphones: $(loudness "$out/switch.wav" 2000 4) dB"
ok "keeps recording when switching to headphones"

echo "--- Window"
export DISPLAY=:99
Xvfb :99 -screen 0 1100x900x24 > /dev/null 2>&1 &
sleep 2
openbox > /dev/null 2>&1 &
sleep 1
printf 'folder=%s\nformat=flac\nshortcut_asked=1\n' "$rec" > "$XDG_CONFIG_HOME/system-audio-recorder/settings.ini"
unset WAYLAND_DISPLAY
eval "$(dbus-launch --sh-syntax)"
launch() {
    "$bin" "$@" 2> "$out/app.log" &
    app=$!
    win=$(timeout 15 xdotool search --sync --onlyvisible --name '^System Audio Recorder$' | head -n 1)
    [ -n "$win" ] || fail "no window: $(cat "$out/app.log")"
    sleep 1
}
click() { xdotool mousemove --window "$win" "$1" "$2" click 1; sleep 0.5; }
shot() { import -window "$win" "$out/$1.png"; }
launch
shot 1-home

xdotool key ctrl+alt+r
sleep 2
shot 2-recording
click 100 256
sleep 2
shot 3-paused
click 100 256
sleep 1
xdotool key ctrl+alt+r
sleep 1
f=$(newest)
within "$(seconds "$f")" 2.8 4.6 || fail "with a pause: $(seconds "$f") s"
within "$(loudness "$f" 1000)" -40 0 || fail "the window recorded silence"
ok "hotkey and pause: $(seconds "$f") s"

"$bin" --toggle; sleep 1; "$bin" --toggle; sleep 1
[ "$(ls "$rec" | wc -l)" = 2 ] || fail "--toggle made no recording"
ok "--toggle"

ffmpeg -v error -i "$work/1000.wav" -t 60 "$rec/Source.wav"
"$bin" "$rec/Source.wav"
sleep 2
xdotool mousemove --window "$win" 44 193 mousedown 1; sleep 0.2
xdotool mousemove --window "$win" 137 193; sleep 0.2; xdotool mouseup 1
xdotool mousemove --window "$win" 416 193 mousedown 1; sleep 0.2
xdotool mousemove --window "$win" 323 193; sleep 0.2; xdotool mouseup 1
sleep 0.5
shot 4-trim
click 125 607
sleep 1
within "$(seconds "$rec/Source (trimmed).wav")" 29 31 || fail "trimming with the mouse"
ok "trimming: $(seconds "$rec/Source (trimmed).wav") s"

click 38 35
click 310 35
sleep 1
shot 5-library
xdotool key Home F2
xdotool type ' No2'
shot 6-rename
xdotool key Return
sleep 1
[ -e "$rec/Source (trimmed) No2.wav" ] || fail "renaming: $(ls "$rec")"
ok "renaming"
xdotool key space
sleep 1
shot 7-playing
xdotool key space
xdotool key Home Delete
sleep 1
[ -e "$XDG_DATA_HOME/Trash/files/Source (trimmed) No2.wav" ] || fail "not in the trash: $(ls "$rec")"
ok "moving to the trash"

xdotool windowsize "$win" 900 800
sleep 1
shot 8-large

echo "--- Closing"
xdotool key Escape
xdotool key ctrl+alt+r
sleep 2
kill -TERM $app
wait $app || fail "quitting gave an error"
f=$(newest)
within "$(seconds "$f")" 1.5 3 || fail "quitting while recording: $(seconds "$f") s"
ok "quitting completes the recording: $(seconds "$f") s"

launch
xdotool key ctrl+alt+r
sleep 3
kill -KILL $app
wait $app || true
launch
shot 9-rescued
f=$(newest)
within "$(seconds "$f")" 1.5 4 || fail "rescue after a crash: $(seconds "$f") s"
ok "rescue after a crash: $(seconds "$f") s"

# The window is still 900 x 800, so the buttons are further to the right.
menu="$XDG_DATA_HOME/applications/SystemAudioRecorder.desktop"
[ ! -e "$menu" ] || fail "a shortcut nobody asked for"
click 730 437
[ -e "$menu" ] || fail "Add shortcut did nothing"
shot 9b-shortcut
rm "$menu"
ok "Add shortcut"

click 835 437
wait $app || fail "Quit SAR gave an error"
ok "Quit SAR ends the app"

echo "--- First start"
rm "$XDG_CONFIG_HOME/system-audio-recorder/settings.ini"
launch
shot 10-welcome
click 200 486
[ -e "$XDG_DATA_HOME/applications/SystemAudioRecorder.desktop" ] || fail "no shortcut in the app menu"
[ ! -e "$XDG_CONFIG_HOME/autostart/SystemAudioRecorder.desktop" ] || fail "starts at login without being asked"
grep -q close_to_tray=0 "$XDG_CONFIG_HOME/system-audio-recorder/settings.ini" || fail "stays in the tray without being asked"
shot 11-started
ok "the welcome screen adds the shortcut and nothing else"

ps -o rss=,time= -p $app | awk '{ print "memory " int($1 / 1024) " MB, processor time " $2 }'
kill -TERM $app
wait $app || fail "quitting gave an error"
echo "ALL OK"
