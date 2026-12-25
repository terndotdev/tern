# Only this fixed operation runs with system authorization. The caller
# passes the package on stdin, not a filename in a writable directory.
set -euo pipefail
export PATH=/usr/bin:/bin LC_ALL=C
umask 077
format=$1 current=$2 version=$3 digest=$4 size=$5 query=$6 expires=$7
(( EPOCHSECONDS <= expires )) || exit 124
dir=$(mktemp -d /var/tmp/tern-update.XXXXXXXX)
trap 'rm -rf -- "$dir"' EXIT
case "$format" in
    deb) file=$dir/update.deb ;;
    arch) file=$dir/update.pkg.tar.zst ;;
    *) exit 20 ;;
esac
timeout 120 head -c "$((size + 1))" > "$file"
[[ $(stat -c %s "$file") == "$size" ]] || exit 20
actual=$(timeout 120 sha256sum "$file")
[[ ${actual%% *} == "$digest" ]] || exit 20
# The package manager's sandbox can now read the verified bytes. Only
# root can replace or write them.
chmod 755 "$dir"
chmod 644 "$file"
umask 022
[[ $(timeout 15 /usr/bin/bash -p -c "$query" tern-query "$current") == "$format" ]] || exit 20
if timeout 3 pgrep -x 'tern|tern-desktop|tern-server' >/dev/null; then exit 21; else [[ $? == 1 ]] || exit 21; fi
(( EPOCHSECONDS <= expires )) || exit 124
case "$format" in
    deb)
        [[ $(timeout 15 dpkg-deb -f "$file" Package) == tern-desktop &&
           $(timeout 15 dpkg-deb -f "$file" Version) == "$version" &&
           $(timeout 15 dpkg-deb -f "$file" Architecture) == amd64 ]] || exit 20
        DEBIAN_FRONTEND=noninteractive apt-get -y --no-remove --reinstall install "$file" </dev/null || exit 22
        ;;
    arch)
        [[ $(timeout 15 pacman -Qp "$file") == "tern-desktop $version-1" ]] || exit 20
        pacman -U --noconfirm "$file" </dev/null || exit 22
        ;;
esac
[[ $(timeout 15 /usr/bin/bash -p -c "$query" tern-query "$version") == "$format" ]]
