#!/bin/bash
# Test toren-connect against the real KDE Connect, each in its own container.
# Usage: tests/kdeconnect.sh path/to/toren-connect
set -euo pipefail
bin=$(realpath "$1")
image=toren-connect-test
net=toren-connect-test

docker build -q -t $image - <<'D' >/dev/null
FROM archlinux:latest
RUN pacman -Syu --noconfirm kdeconnect util-linux procps-ng >/dev/null && pacman -Scc --noconfirm >/dev/null
RUN useradd -m u && mkdir -p /run/u && chown u /run/u && chmod 700 /run/u
USER u
WORKDIR /home/u
ENV XDG_RUNTIME_DIR=/run/u QT_QPA_PLATFORM=offscreen DBUS_SESSION_BUS_ADDRESS=unix:path=/run/u/bus LANG=C.UTF-8
D

clean() { docker rm -f tc-kde tc-us >/dev/null 2>&1 || true; docker network rm $net >/dev/null 2>&1 || true; }
fail() {
    echo "FAILED: $*"
    echo "--- toren-connect"; docker logs tc-us 2>&1 | tail -30
    echo "--- KDE Connect"; docker logs tc-kde 2>&1 | tail -40
    exit 1
}
until_ok() { # what, command...
    local what=$1; shift
    for _ in $(seq 60); do "$@" >/dev/null 2>&1 && { echo "ok: $what"; return; }; sleep 0.5; done
    fail "$what"
}
trap clean EXIT
clean
docker network create $net >/dev/null
docker run -d --name tc-kde -h kdebox --network $net $image \
    bash -c 'dbus-daemon --session --address=$DBUS_SESSION_BUS_ADDRESS --fork; exec $(command -v kdeconnectd || echo /usr/lib/kdeconnectd)' >/dev/null
sleep 2
docker run -d --name tc-us -h torenbox --network $net -e TOREN_CONNECT_CODES=1 -v "$bin:/usr/bin/toren-connect:ro" $image toren-connect daemon >/dev/null

us() { docker exec tc-us "$@"; }
kde() { docker exec tc-kde "$@"; }
ours() { us toren-connect list --json; }
theirs() { kde busctl --user call org.kde.kdeconnect "/modules/kdeconnect/devices/$id" org.kde.kdeconnect.device "$@"; }

kde kdeconnect-cli --version || true
# strangers may only connect while someone looks for them
look() { us timeout 1 toren-connect pair nobody >/dev/null 2>&1 || true; }
found() { look; kde kdeconnect-cli --refresh; ours | grep -q '"name":"kdebox"'; }
until_ok "they find each other" found
seen() { id=$(kde kdeconnect-cli -l --id-only | head -1); [ -n "$id" ]; }
until_ok "KDE Connect lists us" seen

# we ask, KDE Connect says yes
docker exec tc-us bash -c '(echo y; sleep 15) | script -qec "toren-connect pair kdebox" /dev/null >/tmp/pair 2>&1' &
asked() { us grep -q '^Code' /tmp/pair; }
until_ok "we ask to pair" asked
code=$(us sed -n 's/^Code //p' /tmp/pair | tr -d '\r')
echo "our code $code, theirs: $(theirs verificationKey)"
theirs verificationKey | grep -q "$code" || fail "the codes differ"
theirs acceptPairing >/dev/null
wait $! || fail "pairing: $(us cat /tmp/pair)"
until_ok "both are paired" bash -c 'docker exec tc-kde kdeconnect-cli -l | grep -q "paired and reachable"'

us bash -c 'head -c 20000000 /dev/urandom >/tmp/ours.bin'
kde bash -c 'head -c 20000000 /dev/urandom >/tmp/theirs.bin'
us toren-connect send /tmp/ours.bin || fail "sending"
same() { [ "$(us sha256sum "$1" | cut -c1-64)" = "$(kde sha256sum "$2" | cut -c1-64)" ]; }
until_ok "our file arrived whole" same /tmp/ours.bin Downloads/ours.bin
kde kdeconnect-cli -d "$id" --share /tmp/theirs.bin >/dev/null
until_ok "their file arrived whole" same Downloads/theirs.bin /tmp/theirs.bin

# small messages
us toren-connect ping || fail "ping"
us toren-connect ring || fail "ring"
us toren-connect text "from us" || fail "text"
us toren-connect send https://example.org/ours || fail "sending a link"
kde kdeconnect-cli -d "$id" --share https://example.org/theirs >/dev/null
until_ok "their link arrived" bash -c "docker logs tc-us 2>&1 | grep -q 'a link from kdebox'"

# they end it, ask again, and we say yes
look
theirs unpair >/dev/null
until_ok "they ended the pairing" bash -c "docker exec tc-us toren-connect list --json | grep -q '\"paired\":false'"
theirs requestPairing >/dev/null
until_ok "they ask to pair" bash -c "docker exec tc-us toren-connect list | grep -q 'wants to pair'"
us bash -c 'echo y | script -qec "toren-connect pair" /dev/null' | tail -1
until_ok "both are paired again" bash -c 'docker exec tc-kde kdeconnect-cli -l | grep -q "paired and reachable"'

# a restart on our side: connected again without asking
docker restart tc-us >/dev/null
until_ok "it reconnects after a restart" bash -c "docker exec tc-us toren-connect list | grep -q 'connected over Wi-Fi'"

kb=$(us bash -c 'grep VmRSS /proc/$(pgrep -f "toren-connect daemon" | head -1)/status' | awk '{print $2}')
before=$(us cat /proc/1/stat | awk '{print $14+$15}'); sleep 20; after=$(us cat /proc/1/stat | awk '{print $14+$15}')
echo "memory: $((kb / 1024)).$((kb % 1024 * 10 / 1024)) MB, processor while idle: $((after - before)) hundredths of a second in 20 s, size: $(stat -c %s "$bin") bytes"
[ "$kb" -lt 15360 ] || fail "more than 15 MB of memory"
echo "all good"
