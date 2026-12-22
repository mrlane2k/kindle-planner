#!/bin/sh
# Runs the planner on the Kindle: pauses the Kindle's own UI so it cannot draw over us, runs the
# app, and puts everything back when it ends, however it ends.
#
# Runs on a Scribe Colorsoft with firmware 5.20.1. The pause and restore steps are the usual
# ones for firmware 5.x: pillow (the Kindle's overlays) off, the status bar's jobs stopped, the window
# manager frozen, and the screensaver held off (the planner leaves by itself after 20 idle
# minutes, so this cannot drain the battery overnight).
APP=/mnt/us/planner
LOG=$APP/planner.log
LOCK=/tmp/planner.pid

log() { echo "$(date '+%F %T') run.sh: $*" >>"$LOG"; }

if [ -f "$LOCK" ] && kill -0 "$(cat "$LOCK")" 2>/dev/null; then
    log "already running as pid $(cat "$LOCK")"
    exit 0
fi
echo $$ >"$LOCK"

# Keep the log small: start a new one past 256 KB.
if [ -f "$LOG" ] && [ "$(wc -c <"$LOG")" -gt 262144 ]; then mv -f "$LOG" "$LOG.old"; fi

STOPPED_JOBS=""
AWESOME_STOPPED=no
PILLOW_DISABLED=no
PREVENT_BEFORE=0
RESTORED=no

restore() {
    [ "$RESTORED" = yes ] && return
    RESTORED=yes
    lipc-set-prop com.lab126.powerd preventScreenSaver "$PREVENT_BEFORE" 2>/dev/null
    for job in $STOPPED_JOBS; do start "$job" >/dev/null 2>&1; done
    [ "$AWESOME_STOPPED" = yes ] && killall -CONT awesome 2>/dev/null
    if [ "$PILLOW_DISABLED" = yes ]; then
        lipc-set-prop com.lab126.pillow disableEnablePillow enable 2>/dev/null
    fi
    # Ask for the Library again, which repaints the whole screen.
    lipc-set-prop com.lab126.appmgrd start app://com.lab126.booklet.home 2>/dev/null
    rm -f "$LOCK"
    log "Kindle UI restored"
}
trap 'restore; exit 0' INT TERM HUP
trap restore EXIT

log "starting on $(cat /etc/prettyversion.txt 2>/dev/null)"
# Launchers can start us niced; go back to normal priority for the pen's sake.
[ "$(nice)" -gt 0 ] 2>/dev/null && renice -n "-$(nice)" $$ >/dev/null 2>&1

# The status bar (clock, battery) is its own job on 5.17+ and draws over everything.
for conf in /etc/upstart/*status*.conf /etc/upstart/*chrome*.conf; do
    [ -f "$conf" ] || continue
    job=$(basename "$conf" .conf)
    if stop "$job" >/dev/null 2>&1; then STOPPED_JOBS="$STOPPED_JOBS $job"; fi
done
lipc-set-prop com.lab126.pillow disableEnablePillow disable 2>/dev/null && PILLOW_DISABLED=yes
if killall -STOP awesome 2>/dev/null; then AWESOME_STOPPED=yes; fi
PREVENT_BEFORE=$(lipc-get-prop -i com.lab126.powerd preventScreenSaver 2>/dev/null)
[ -n "$PREVENT_BEFORE" ] || PREVENT_BEFORE=0
lipc-set-prop com.lab126.powerd preventScreenSaver 1 2>/dev/null
log "paused: pillow $PILLOW_DISABLED, awesome $AWESOME_STOPPED, jobs:$STOPPED_JOBS"
# For the log only: whether Wi-Fi is up as we start (calendar sync needs it).
log "wifi: $(lipc-get-prop com.lab126.wifid cmState 2>/dev/null || echo unknown)"

"$APP/planner" --data "$APP" >>"$LOG" 2>&1
log "planner ended with status $?"
restore
