#!/bin/bash
# The app in an emulator against the real service on this machine.
# Pictures of the screens end up in shots/.
#   emulator.sh UNSIGNED.apk NEWER.apk TOREN-CONNECT
set -euo pipefail
apk=$1 newer=$2 bin=$3 app=io.github.toren_linux.connect
mkdir -p shots
home=$(mktemp -d) run=$(mktemp -d)
# a session bus of its own, to see what the service tells the desktop
{ read -r DBUS_SESSION_BUS_ADDRESS; read -r bus; } < <(dbus-daemon --session --fork --print-address=1 --print-pid=1)
export DBUS_SESSION_BUS_ADDRESS
export TOREN_CONNECT_ADDRESS=10.0.2.2 # this machine, from inside the emulator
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
mkdir -p "$home/.local/share/toren-connect"
cp "$apk" "$home/.local/share/toren-connect/toren-connect.apk"
apksigner=$(ls "$ANDROID_HOME"/build-tools/*/apksigner | sort -V | tail -1)
# The computer makes an app for itself, and a phone fetches it as from the code
# on the screen. It is offered until somebody uses it.
make() {
	rm -f share.txt
	pc app --json > share.txt &
	for _ in $(seq 40); do grep -q rows share.txt && break; sleep 0.25; done
	curl -fsS -o "$1" "$(head -1 share.txt | jq -r .link)/toren-connect.apk" || fail "fetching the app"
	"$apksigner" verify --verbose --print-certs --min-sdk-version 29 "$1" | grep -E 'scheme v2|DN' || fail "the signature is wrong"
}
# the person at the computer answers; the phone has to show the same code
answer() {
	for _ in $(seq 30); do is '.pairing == "asks"' && break; sleep 1; done
	is '.pairing == "asks" and .paired == false' || fail "nobody asks"
	shot "$2"
	code=$(pc list --json | jq -r '.[0].code')
	adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
	adb shell cat /sdcard/ui.xml | grep -qF "text=\"$code\"" || fail "the phone does not show the code $code"
	pc list --json | jq -c "{do: \"answer\", id: .[0].id, code: .[0].code, yes: $1}" | XDG_RUNTIME_DIR=$run python3 -c '
import os, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["XDG_RUNTIME_DIR"] + "/toren-connect.sock")
s.sendall(sys.stdin.read().encode())
print(s.makefile().readline())'
}
connected() { for _ in $(seq 40); do is '.paired and (.connected | length > 0) and .battery != null' && return; sleep 1; done; fail "not paired"; }
# There is no Hyprland here: these two answer as it and the recorder would.
fake=$(mktemp -d)
cat > "$fake/hyprctl" << 'EOF'
#!/bin/bash
echo "hyprctl $*" >> "$FAKE/calls"
case "$*" in
*"output create"*) touch "$FAKE/there" ;;
*"output remove"*) rm -f "$FAKE/there" ;;
*eval*) grep -oE '[0-9]+x[0-9]+@' <<< "$*" | head -1 | tr -d @ > "$FAKE/size" ;;
*monitors*) [ ! -e "$FAKE/there" ] || echo "Monitor toren-screen (ID 1):" ;;
esac
EOF
cat > "$fake/wf-recorder" << 'EOF'
#!/bin/bash
echo "wf-recorder $*" >> "$FAKE/calls"
case "$*" in *vaapi*) exit 1 ;; esac
exec ffmpeg -v error -y -re -f lavfi -i "testsrc2=size=$(cat "$FAKE/size"):rate=30" -c:v libx264 -pix_fmt yuv420p -preset ultrafast -tune zerolatency -g 3600 -flush_packets 1 -f flv "${@: -1}"
EOF
chmod +x "$fake"/*
service() {
	FAKE=$fake PATH=$fake:$PATH HOME=$home XDG_RUNTIME_DIR=$run "$bin" daemon >> pc.log 2>&1 &
	service=$!
}
service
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
# Android's hint about full screen would take the first press of Back
adb shell settings put secure immersive_mode_confirmations confirmed
make first.apk
adb install -g first.apk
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
shot 1-made
tap Connect
answer true 2-code
connected
for _ in $(seq 10); do grep -q '"used":true' share.txt && break; sleep 1; done
grep -q '"used":true' share.txt || fail "the used app is still offered"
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
# the phone as a second screen: first the person at the computer is asked
tap 'Use as second screen'
told 'as a second screen?'
shot 16-screen-asks
[ ! -e "$fake/there" ] || fail "a screen before anybody allowed it"
pc allow screen on
for _ in $(seq 20); do grep -q 'is a screen of' pc.log && break; sleep 1; done
grep -q 'is a screen of' pc.log || fail "allowing it did not start it"
sleep 8
shot 17-screen
# a finger on it asks once, and does nothing until it is allowed
adb shell input tap 600 500
adb shell input swipe 600 700 600 300 300
told 'be touched?'
[ "$(grep -c 'be touched?' desktop.log)" = 1 ] || fail "it asked more than once"
grep -q '^touch:' pc.log && fail "a touch before anybody allowed it"
pc allow touch on
sleep 1
adb shell input tap 600 500
for _ in $(seq 10); do grep -q '^touch:' pc.log && break; sleep 1; done
# there is no desktop here to touch: it got as far as looking for one
grep -q '^touch: there is no desktop' pc.log || fail "the touch did not arrive"
adb shell input keyevent KEYCODE_BACK
for _ in $(seq 15); do grep -q 'pictures shown' pc.log && break; sleep 1; done
grep 'second screen:' pc.log || true
[ "$(grep -oE '[0-9]+ pictures shown' pc.log | tail -1 | cut -d' ' -f1)" -gt 30 ] || { cat "$fake/calls"; fail "the pictures were not shown"; }
sleep 1
[ ! -e "$fake/there" ] || fail "the screen stayed on the computer"
# the other way round: the phone looks for the computer
tap 'Find my laptop'
told 'is looking for this computer'
shot 15-find
tap 'Stop ringing'
for _ in $(seq 10); do grep -q 'it stopped ringing' pc.log && break; sleep 1; done
grep -q 'it stopped ringing' pc.log || fail "the computer still rings"
pc ring
sleep 1
adb shell dumpsys notification --noredact > notes.txt
grep -q 'looking for this phone' notes.txt || fail "it does not ring"
shot 6-ring
shakes() { adb shell dumpsys vibrator_manager | tr -d '\r' | grep -iE -A2 'current ?vibration' | head -8; }
echo "while it rings:"; shakes
tap 'Found it' # from the screen, not the way it was started
sleep 1
echo "after it was found:"; shakes
adb shell dumpsys notification --noredact > notes.txt
grep -q 'looking for this phone' notes.txt && fail "it still rings"
adb shell input swipe 500 1600 500 400 300; shot 7-switches

# it finds the computer again by itself after a restart
adb shell am force-stop $app
sleep 2
adb shell am start -W -n $app/io.github.toren_linux.connect.MainActivity
for _ in $(seq 20); do is '.connected | length > 0' && break; sleep 1; done
is '.connected | length > 0' || fail "not connected again"
adb shell cmd uimode night no; shot 8-light

# revoked: that app is worth nothing now, and a new one takes its place
pc unpair
tap Connect # the app shows it again, on its own page
tap Connect # yes, connect
for _ in $(seq 30); do
	adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
	adb shell cat /sdcard/ui.xml | grep -q 'did not accept' && break
	sleep 1
done
adb shell cat /sdcard/ui.xml | grep -q 'did not accept' || fail "the revoked app was not refused"
shot 10-revoked
[ "$(pc list --json | jq '[.[] | select(.paired or .pairing)] | length')" = 0 ] || fail "the revoked app got in"
make second.apk
cmp -s first.apk second.apk && fail "it is the same app"
adb shell am force-stop $app
adb install -r -g second.apk || fail "the new app does not replace the old one"
adb shell am start -W -n $app/io.github.toren_linux.connect.MainActivity
tap Connect
answer true 11-again
connected

# the computer gets a newer app and brings it to the phone, which stays paired
version() { adb shell dumpsys package $app | grep -oE 'versionCode=[0-9]+' | head -1; }
old=$(version)
cp "$newer" "$home/.local/share/toren-connect/toren-connect.apk"
kill $service; wait $service || true; service
adb shell appops set $app REQUEST_INSTALL_PACKAGES allow
adb shell am start -W -n $app/io.github.toren_linux.connect.MainActivity
for _ in $(seq 40); do
	adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
	adb shell cat /sdcard/ui.xml | grep -qF 'Update ready' && break
	sleep 1
done
shot 12-update
tap Update # in the app
for _ in $(seq 20); do grep -q 'sent the new app' pc.log && break; sleep 1; done
grep -q 'sent the new app' pc.log || fail "the computer did not send the new app"
sleep 3; shot 13-android-asks
[ "$(version)" != "$old" ] || tap Update # Android asks
for _ in $(seq 30); do [ "$(version)" != "$old" ] && break; sleep 1; done
[ "$(version)" != "$old" ] || fail "the new app was not installed"
echo "$old, now $(version)"
sleep 3
adb shell am start -W -n $app/io.github.toren_linux.connect.MainActivity
connected
shot 14-updated
[ "$(pc list --json | jq '[.[] | select(.pairing)] | length')" = 0 ] || fail "it had to pair again"
adb shell cmd uimode night yes
# what it says when the computer is gone
kill $service; for _ in $(seq 40); do
	adb shell uiautomator dump /sdcard/ui.xml > /dev/null 2>&1 || true
	adb shell cat /sdcard/ui.xml | grep -qF 'Look again' && break
	sleep 1
done
adb shell cat /sdcard/ui.xml | grep -qF 'Look again' || fail "it does not say that the computer is gone"
shot 9-gone
adb logcat -d | grep -A30 'FATAL EXCEPTION' && fail "the app crashed"
adb logcat -d | grep "ANR in $app" && fail "the app hung"
echo "all good"
