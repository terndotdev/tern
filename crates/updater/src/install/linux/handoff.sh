# Runs as the desktop user. Do not inherit the app's pipes, including the
# server's lifetime pipe. Every wait has a deadline.
set -u
original_path=$PATH
original_mask=$(umask)
export PATH=/usr/bin:/bin
umask 077
parent=$1 archive=$2 result=$3 format=$4 current=$5 version=$6 digest=$7 size=$8 query=$9 upgrade=${10}
(( EUID != 0 )) || exit 1

record() {
    local tmp
    tmp=$(mktemp -- "$result.XXXXXXXX") || return 1
    printf '%s\n' "$1" > "$tmp" && mv -fT -- "$tmp" "$result"
}

finish() {
    record "$1"
    export PATH="$original_path"
    umask "$original_mask"
    exec /usr/lib/tern-desktop/tern
}

# The original app may still be flushing its last edits. Never start a
# second copy if the original did not quit.
deadline=$((SECONDS + 45))
while [[ -e /proc/$parent ]]; do
    if (( SECONDS >= deadline )); then record busy; exit 1; fi
    sleep 0.1
done
while :; do
    timeout 3 pgrep -x 'tern|tern-desktop|tern-server' >/dev/null
    case $? in
        1) break ;;
        0) if (( SECONDS >= deadline )); then finish busy; fi ;;
        *) finish busy ;;
    esac
    sleep 0.2
done

# Refuse an altered cache entry before asking for authentication. The
# authorized process will hash its own private copy independently.
[[ -f $archive && ! -L $archive ]] || finish changed
actual=$(timeout 120 sha256sum -- "$archive") || finish changed
[[ ${actual%% *} == "$digest" ]] || finish changed
record pending || finish failed
# Open the input as the regular user. The privileged process receives no
# user-controlled pathname and never writes to the user's cache.
# Stop waiting, never kill apt/dpkg or pacman mid-transaction. A late
# authorization cannot start an upgrade after the consent window expires.
# If the package manager is still busy, do not start a possibly half-written app.
expires=$((EPOCHSECONDS + 300))
/usr/bin/pkexec --disable-internal-agent /usr/bin/bash -p -c "$upgrade" tern-upgrade \
    "$format" "$current" "$version" "$digest" "$size" "$query" "$expires" < "$archive" &
installer=$!
if ! timeout -k 5 1200 tail -s 0.2 --pid="$installer" -f /dev/null; then
    record timeout
    exit 1
fi
wait "$installer"
case $? in
    0)   finish "installed $version" ;;
    20)  finish changed ;;
    21)  finish busy ;;
    126) finish cancelled ;;
    127) finish authorization ;;
    124) finish timeout ;;
    *)
        # A failed transaction may have unpacked only some files. Reopen
        # automatically only when the original package is still installed.
        if [[ $(timeout 15 /usr/bin/bash -p -c "$query" tern-query "$current") == "$format" ]]; then
            finish failed
        fi
        record failed
        exit 1
        ;;
esac
