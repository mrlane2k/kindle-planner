#!/bin/sh
# Name: Planner
# Author: Planner
# Icon: @ICON@
# DontUseFBInk
#
# Scriptlet launcher: copy this one file to the Kindle's documents folder and tap Planner in the
# Library. The app itself is appended below (a tar archive after the marker line at the end) and
# is unpacked to /mnt/us/planner on first run, and again whenever this file is a newer build.
# Everything it does is noted in /mnt/us/planner/planner.log.
APP=/mnt/us/planner
LOG=$APP/planner.log
BUILD_ID=@BUILD_ID@
mkdir -p "$APP"
log() { echo "$(date '+%F %T') Planner.sh: $*" >>"$LOG"; }
log "tapped (build $BUILD_ID)"

if [ -n "$KOREADER_DIR" ]; then
    log "not starting: quit KOReader first; it holds the pen and the touch screen"
    exit 3
fi
if [ ! -f "$APP/planner" ] || [ "$(cat "$APP/BUILD_ID" 2>/dev/null)" != "$BUILD_ID" ]; then
    LINE=$(awk '/^__PLANNER_APP_ARCHIVE__$/ { print NR + 1; exit }' "$0")
    if [ -z "$LINE" ] || ! tail -n +"$LINE" "$0" | tar -xf - -C "$APP" 2>>"$LOG"; then
        log "could not unpack the app from $0 into $APP"
        exit 1
    fi
    echo "$BUILD_ID" >"$APP/BUILD_ID"
    log "unpacked build $BUILD_ID into $APP"
fi
chmod +x "$APP/planner" "$APP/run.sh" 2>/dev/null

# Detach, so the planner keeps running whatever the Library does with this script.
if command -v setsid >/dev/null 2>&1; then
    setsid sh "$APP/run.sh" </dev/null >/dev/null 2>&1 &
else
    nohup sh "$APP/run.sh" </dev/null >/dev/null 2>&1 &
fi
exit 0
