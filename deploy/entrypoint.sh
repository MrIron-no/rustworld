#!/bin/sh
# PID 1 of the RustWorld container. The daemon is not exec'ed: a hot upgrade (`rustworld ctl upgrade`, SIGUSR2)
# replaces the running daemon with a new process that the old one started and that outlives it, so the container
# must not end with the first one. This script starts the daemon with a pidfile (every successor rewrites it),
# forwards SIGTERM/SIGINT (stop) and SIGHUP/SIGUSR2 (rehash, hot upgrade) to the pid in the pidfile, reaps the
# processes re-parented to it (each upgraded-away daemon), and exits once no daemon is left. As PID 1 it would
# otherwise ignore every signal it has no trap for, so `docker kill --signal HUP` would reach nobody.
#
# Exit status: 0 when the last daemon stopped cleanly (it writes 0 to `<pidfile>.status`; a process upgraded away
# writes nothing) or a stop signal was forwarded; otherwise the first daemon's exit status if that was not 0, else 1
# (a daemon that crashed after an upgrade).
#
# `docker run <image> ctl ...`, `check-config ...` and `hash-token` run that command directly instead. Any other
# arguments go to `rustworld run` (a leading `run` is dropped, so `docker run <image> run --config <file>` works);
# `--config` and `--pidfile` given there replace the defaults.
set -eu

BINARY=${RUSTWORLD_BINARY:-/usr/local/bin/rustworld}
CONFIG=${RUSTWORLD_CONFIG:-/etc/rustworld/rustworld.toml}
PIDFILE=${RUSTWORLD_PIDFILE:-/var/lib/rustworld/rustworld.pid}
# Where the process table is read (tests point it at a fake one).
PROC_ROOT=${RUSTWORLD_PROC:-/proc}
# Process names (comm, at most 15 bytes) of the daemon's builds: rustworld, and any name starting with it (an upgrade
# to rustworld-next counts too).
PROC=rustworld

case "${1:-}" in
    ctl | check-config | hash-token | help | --help | -h | --version | -V)
        exec "$BINARY" "$@"
        ;;
    run)
        shift
        ;;
esac

# `--config` and `--pidfile` among the arguments replace the defaults.
has_config=
has_pidfile=
prev=
for arg in "$@"; do
    case "$prev" in
        --config) CONFIG=$arg has_config=1 ;;
        --pidfile) PIDFILE=$arg has_pidfile=1 ;;
    esac
    case "$arg" in
        --config=*) CONFIG=${arg#--config=} has_config=1 ;;
        --pidfile=*) PIDFILE=${arg#--pidfile=} has_pidfile=1 ;;
    esac
    prev=$arg
done
[ -n "$has_config" ] || set -- "$@" --config "$CONFIG"
[ -n "$has_pidfile" ] || set -- "$@" --pidfile "$PIDFILE"
STATUS_FILE=$PIDFILE.status

if [ ! -f "$CONFIG" ]; then
    echo "entrypoint: missing config file $CONFIG (mount it into the container)" >&2
    exit 1
fi

# Whether process $1 is a daemon: its command name starts with $PROC and its arguments include `run` (not a
# `rustworld ctl ...`). Zombies are not.
is_daemon() {
    line=$(cat "$PROC_ROOT/$1/stat" 2>/dev/null) || return 1
    case "$line" in
        *" ($PROC"*") Z "*) return 1 ;;
        *" ($PROC"*") "*) ;;
        *) return 1 ;;
    esac
    args=$(tr '\0' '\n' <"$PROC_ROOT/$1/cmdline" 2>/dev/null) || return 1
    case "
$args
" in
        *"
run
"*) return 0 ;;
    esac
    return 1
}

# The pids of the daemon processes left in the container, this script left out.
daemons() {
    for stat in "$PROC_ROOT"/[0-9]*/stat; do
        pid=${stat#"$PROC_ROOT"/}
        pid=${pid%/stat}
        [ "$pid" != "$$" ] || continue
        if is_daemon "$pid"; then
            echo "$pid"
        fi
    done
}

# The pid the pidfile names, if that process runs and is a daemon (not a process that reused the pid).
current_pid() {
    pid=$(cat "$PIDFILE" 2>/dev/null) || return 1
    case "$pid" in
        '' | *[!0-9]*) return 1 ;;
    esac
    kill -0 "$pid" 2>/dev/null || return 1
    comm=$(cat "$PROC_ROOT/$pid/comm" 2>/dev/null) || return 1
    case "$comm" in
        "$PROC"*) ;;
        *) return 1 ;;
    esac
    echo "$pid"
}

# The signal a stop asked for, and the pid it was last sent to: a stop that arrives during an upgrade reaches the old
# process, which may hand over and exit regardless, so the successor gets it once the pidfile names it.
stop_sig=
stopped_pid=

forward() {
    stop_sig=$1
    if pid=$(current_pid); then
        stopped_pid=$pid
        kill "-$stop_sig" "$pid" 2>/dev/null || true
    else
        # Between an upgrade's commit and the successor rewriting the pidfile: tell every daemon process.
        for pid in $(daemons); do
            kill "-$stop_sig" "$pid" 2>/dev/null || true
        done
    fi
}

# A signal that is no stop (SIGHUP: rehash; SIGUSR2: hot upgrade) goes to the daemon the pidfile names, once. Between an
# upgrade's commit and the successor rewriting the pidfile there is none: the signal is dropped with a note, never sent
# to every daemon (a second SIGUSR2 would start a second upgrade).
relay() {
    if pid=$(current_pid); then
        kill "-$1" "$pid" 2>/dev/null || true
    else
        echo "entrypoint: SIG$1 not forwarded: no daemon in the pidfile (an upgrade in progress?); send it again" >&2
    fi
}

trap 'forward TERM' TERM
trap 'forward INT' INT
trap 'relay HUP' HUP
trap 'relay USR2' USR2

rm -f "$PIDFILE" "$STATUS_FILE"
"$BINARY" run "$@" &
first=$!

# `wait` returns early when a trapped signal arrives, and the shell reaps every exited child meanwhile (the first
# daemon and the upgraded-away ones it adopts as PID 1).
first_status=0
while :; do
    sleep 1 &
    wait $! 2>/dev/null || true
    if [ -n "$first" ] && ! kill -0 "$first" 2>/dev/null; then
        wait "$first" 2>/dev/null && first_status=0 || first_status=$?
        first=
    fi
    [ -n "$first" ] || [ -n "$(daemons)" ] || break
    if [ -n "$stop_sig" ] && pid=$(current_pid) && [ "$pid" != "$stopped_pid" ]; then
        forward "$stop_sig"
    fi
done

if [ "$(cat "$STATUS_FILE" 2>/dev/null)" = 0 ] || [ -n "$stop_sig" ]; then
    exit 0
fi
if [ "$first_status" -ne 0 ]; then
    exit "$first_status"
fi
echo "entrypoint: the daemon ended without a clean stop" >&2
exit 1
