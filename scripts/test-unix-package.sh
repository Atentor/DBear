#!/usr/bin/env bash
# Open the packaged application with an isolated profile and wait for a frame.
set -euo pipefail
work="$(mktemp -d)"
app_pid=
weston_pid=
mounted=
cleanup() {
    if [[ -n "$app_pid" ]]; then kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; fi
    if [[ -n "$weston_pid" ]]; then kill "$weston_pid" 2>/dev/null || true; wait "$weston_pid" 2>/dev/null || true; fi
    if [[ -n "$mounted" ]]; then hdiutil detach "$mounted"; fi
    rm -rf "$work"
}
trap cleanup EXIT

package="$(pwd)/$1"
cd "$work"
export HOME="$work/home"
mkdir "$HOME"
if [[ "$package" = *.dmg ]]; then
    mkdir image
    hdiutil attach -nobrowse -readonly -mountpoint "$work/image" "$package"
    mounted="$work/image"
    codesign --verify --strict "$mounted/DBear.app"
    binary="$mounted/DBear.app/Contents/MacOS/DBear"
else
    "$package" --appimage-extract >/dev/null
    binary="$work/squashfs-root/AppRun"
fi

check_frame() {
    export DBEAR_UI_TRACE="$work/$1.jsonl"
    "$binary" &
    app_pid=$!
    for ((try=0; try<120; try++)); do
        kill -0 "$app_pid" 2>/dev/null || { wait "$app_pid"; return 1; }
        if [[ -f "$DBEAR_UI_TRACE" ]] && grep -q '"event":"frame"' "$DBEAR_UI_TRACE"; then
            head -n 1 "$DBEAR_UI_TRACE" | jq -e --arg version "${DBEAR_RELEASE_TAG#v}" '.event == "capture" and .version == $version' >/dev/null
            grep -m 1 '"event":"renderer"' "$DBEAR_UI_TRACE" | jq -e '.backend == "softbuffer" and .width_px > 0 and .height_px > 0' >/dev/null
            kill "$app_pid"
            wait "$app_pid" || true
            app_pid=
            echo "DBear rendered a frame ($1)."
            return 0
        fi
        sleep 0.25
    done
    echo "Timed out waiting for the first frame ($1)." >&2
    return 1
}

if [[ "$package" = *.dmg ]]; then
    check_frame macos
else
    # The caller provides an X11 display via xvfb-run.
    unset WAYLAND_DISPLAY
    check_frame x11
    unset DISPLAY
    export XDG_RUNTIME_DIR="$work/runtime"
    export WAYLAND_DISPLAY=dbear-wayland
    mkdir -m 700 "$XDG_RUNTIME_DIR"
    weston --backend=headless-backend.so --use-pixman --socket="$WAYLAND_DISPLAY" --idle-time=0 &
    weston_pid=$!
    for ((try=0; try<60; try++)); do
        [[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
        kill -0 "$weston_pid"
        sleep 0.25
    done
    check_frame wayland
fi
