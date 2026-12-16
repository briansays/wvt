#!/bin/sh
# The entry point of the "web" image (docker/Dockerfile): wvt on a virtual X
# server in the container, shown in a web browser through noVNC. The host
# needs no X server. Refer to "In a web browser" in docker/README.md.
#
#   Xvfb :99            the X server, in memory (no GPU: Mesa or the software renderer)
#   x11vnc              serves display :99 as VNC, only inside the container
#   websockify + noVNC  serve the VNC as a web page on port 6080
#   wvt "$@"            the window fills the screen; when wvt stops, the container stops
#
# Variables: WVT_WEB_GEOMETRY (1600x950), WVT_VNC_PASSWORD (empty: no password;
# compose.yaml publishes the port only on 127.0.0.1 of the host).
set -eu

geometry=${WVT_WEB_GEOMETRY:-1600x950}
case $geometry in
    *[!0-9x]* | x* | *x | *x*x*) echo "wvt-web: WVT_WEB_GEOMETRY must be WxH, not '$geometry'" >&2; exit 2 ;;
    *x*) ;;
    *) echo "wvt-web: WVT_WEB_GEOMETRY must be WxH, not '$geometry'" >&2; exit 2 ;;
esac
export DISPLAY=:99
run=$(mktemp -d)

Xvfb :99 -screen 0 "${geometry}x24" -nolisten tcp >"$run/xvfb.log" 2>&1 &
pids=$!
i=0
until [ -S /tmp/.X11-unix/X99 ]; do
    i=$((i + 1))
    if [ $i -gt 100 ]; then
        echo "wvt-web: Xvfb did not start:" >&2
        cat "$run/xvfb.log" >&2
        exit 1
    fi
    sleep 0.1
done

if [ -n "${WVT_VNC_PASSWORD:-}" ]; then
    x11vnc -storepasswd "$WVT_VNC_PASSWORD" "$run/passwd" >/dev/null 2>&1
    auth="-rfbauth $run/passwd"
else
    auth=-nopw
fi
# -localhost: only websockify (in this container) connects to the VNC port.
# shellcheck disable=SC2086
x11vnc -display :99 -localhost -rfbport 5900 -forever -shared -quiet -noxdamage $auth \
    >"$run/x11vnc.log" 2>&1 &
pids="$pids $!"
websockify --web /usr/share/novnc 6080 localhost:5900 >"$run/websockify.log" 2>&1 &
pids="$pids $!"

stop() {
    # shellcheck disable=SC2086
    kill $pids 2>/dev/null || true
    rm -rf "$run"
}
trap stop EXIT
trap 'exit 130' INT TERM

echo "wvt-web: open http://localhost:${WVT_WEB_PORT:-6080}/vnc.html?autoconnect=1&resize=scale"
wvt --geometry "$geometry" "$@"
