#!/bin/bash
# The app in an emulator against the real service on this machine.
# Pictures of the screens end up in shots/.
#   emulator.sh APP.apk TOREN-CONNECT
set -euo pipefail
apk=$1 bin=$2 app=io.github.toren_linux.connect.test
mkdir -p shots
home=$(mktemp -d) run=$(mktemp -d)
# a session bus of its own, to see what the service tells the desktop
{ read -r DBUS_SESSION_BUS_ADDRESS; read -r bus; } < <(dbus-daemon --session --fork --print-address=1 --print-pid=1)
export DBUS_SESSION_BUS_ADDRESS
pc() { HOME=$home XDG_RUNTIME_DIR=$run "$bin" "$@"; }
is() { pc list --json | jq -e ".[0] | $1" > /dev/null; }
fail() {
	echo "FAILED: $1"
	adb exec-out screencap -p > shots/failed.png || true
	adb logcat -d | grep -iE 'toren|AndroidRuntime|link|bluetooth' | tail -80 || true
	cat pc.log
	pc list || true
	exit 1
}
# "… isn't responding" about the emulator's own apps covers our app
calm() {
	for _ in 1 2 3; do
		adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
		b=$(adb shell cat /sdcard/ui.xml | tr '>' '\n' | grep -F 'resource-id="android:id/aerr_wait"' | grep -oE 'bounds="[^"]*"' | head -1 | tr -c '0-9\n' ' ' || true)
		[ -n "$b" ] || return 0
		read -r x1 y1 x2 y2 <<< "$b"
		adb shell input tap $(((x1 + x2) / 2)) $(((y1 + y2) / 2))
		sleep 1
	done
}
shot() { sleep 2; calm; adb exec-out screencap -p > "shots/$1.png"; }
# wait for a text on the screen and tap it
tap() {
	for _ in $(seq 20); do
		calm
		adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
		b=$(adb shell cat /sdcard/ui.xml | tr '>' '\n' | grep -F "text=\"$1\"" | grep -oE 'bounds="[^"]*"' | head -1 | tr -c '0-9\n' ' ' || true)
		if [ -n "$b" ]; then
			read -r x1 y1 x2 y2 <<< "$b"
			adb shell input tap $(((x1 + x2) / 2)) $(((y1 + y2) / 2))
			return
		fi
		sleep 1
	done
	fail "no button \"$1\""
}
HOME=$home XDG_RUNTIME_DIR=$run "$bin" daemon > pc.log 2>&1 &
dbus-monitor "interface='org.freedesktop.Notifications'" > desktop.log 2>&1 &
# the desktop is told something with this text
told() {
	for _ in $(seq 15); do grep -qF "$1" desktop.log && return; sleep 1; done
	cat desktop.log
	fail "the desktop was not told: $1"
}
# nothing may stay behind: the caller waits for everything that holds its output
trap 'kill $(jobs -p) $bus 2> /dev/null' EXIT
# The computer calls the phone back, and it has the first port itself. So keep
# that port busy in the emulator; the app takes the next, and that is forwarded.
# the slow emulator's own apps may hang; their question must not cover ours
adb shell settings put global hide_error_dialogs 1
adb install -g "$apk"
adb shell toybox nc -l -p 1716 > /dev/null 2>&1 < /dev/null &
sleep 1
adb forward tcp:1717 tcp:1717
# and the same for files, one port for each direction
adb reverse tcp:1739 tcp:1739
adb forward tcp:1740 tcp:1740
adb shell cmd notification allow_listener $app/io.github.toren_linux.connect.Notes
# some of the machines this runs on start the emulator without a network
online() { for _ in $(seq 15); do adb shell ping -c 1 -W 1 10.0.2.2 > /dev/null 2>&1 && return; sleep 1; done; return 1; }
for _ in 1 2 3; do
	online && break
	echo "no network in the emulator, switching it off and on"
	adb shell svc wifi disable; adb shell svc data disable; sleep 3
	adb shell svc wifi enable; adb shell svc data enable
done
online || fail "the emulator has no network"
adb shell cmd uimode night yes
adb shell am start -W -n $app/io.github.toren_linux.connect.MainActivity
shot 1-welcome
# what the QR code says; it works as long as the asker stays
XDG_RUNTIME_DIR=$run python3 -u - > qr.txt <<'PY' &
import os, socket
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["XDG_RUNTIME_DIR"] + "/toren-connect.sock")
s.sendall(b'{"do":"invite"}\n')
for line in s.makefile():
    print(line)
PY
for _ in $(seq 20); do grep -q '#v=1' qr.txt && break; sleep 0.5; done
link=$(grep -oE '#v=1[^" ]*' qr.txt | head -1)
# from inside the emulator this machine is 10.0.2.2
link="torenconnect://pair$(echo "$link" | sed -E 's/&a=[^&]*/\&a=10.0.2.2/')"
adb shell "am start -W -a android.intent.action.VIEW -d '$link'"
shot 2-scan
tap Connect
for _ in $(seq 40); do is '.paired and (.connected | length > 0) and .battery != null' && break; sleep 1; done
is '.paired and (.connected | length > 0) and .battery != null' || fail "not paired"
shot 3-connected

# a file each way
head -c 300000 /dev/urandom > "$home/from pc.bin"
pc send "$home/from pc.bin" || fail "sending to the phone"
for i in $(seq 15); do adb shell ls /sdcard/Download | grep -q 'from pc.bin' && break; sleep 1; done
adb pull "/sdcard/Download/from pc.bin" got.bin && cmp got.bin "$home/from pc.bin" || fail "the file on the phone is different"
adb shell "am start -W -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'https://example.org/x' -n $app/io.github.toren_linux.connect.ShareActivity"
sleep 2
grep -q 'a link from' pc.log || fail "sharing a link"

# a notification of another app, and its icon
adb shell "cmd notification post -t 'Ana' chat 'hello from the phone'" > /dev/null
told 'hello from the phone'
shot 4-notification
# a call, with its number, and the end of it
adb emu gsm call 5551234
told 'Call on'
told '5551234'
adb emu gsm cancel 5551234
told 'Missed call on'
tap Slideshow
shot 5-slides
adb shell input keyevent KEYCODE_BACK
pc ring
sleep 1
adb shell dumpsys notification --noredact > notes.txt
grep -q 'looking for this phone' notes.txt || fail "it does not ring"
shot 6-ring
pc ring
adb shell input swipe 500 1600 500 400 300; shot 7-switches

# it finds the computer again by itself after a restart
adb shell am force-stop $app
sleep 2
adb shell am start -W -n $app/io.github.toren_linux.connect.MainActivity
for _ in $(seq 20); do is '.connected | length > 0' && break; sleep 1; done
is '.connected | length > 0' || fail "not connected again"
adb shell cmd uimode night no; shot 8-light
adb shell cmd uimode night yes
# what it says when the computer is gone
kill %1; for _ in $(seq 40); do
	adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
	adb shell cat /sdcard/ui.xml | grep -qF 'Look again' && break
	sleep 1
done
adb shell cat /sdcard/ui.xml | grep -qF 'Look again' || fail "it does not say that the computer is gone"
shot 9-gone
adb logcat -d | grep -A30 'FATAL EXCEPTION' && fail "the app crashed"
adb logcat -d | grep "ANR in $app" && fail "the app hung"
echo "all good"
