# Read-only. Called once by the app and again immediately before upgrading.
set -eu
(( EUID != 0 )) || [[ -n ${PKEXEC_UID:-} ]]
export PATH=/usr/bin:/bin LC_ALL=C
app=/usr/lib/tern-desktop/tern
server=/usr/lib/tern-desktop/tern-server
[[ -x $app && -x $server ]]
if [[ -x /usr/bin/dpkg-query && -x /usr/bin/apt-get ]] &&
   [[ $(dpkg-query -W -f='${Status} ${Version} ${Architecture}' tern-desktop) == "install ok installed $1 amd64" ]] &&
   [[ $(dpkg-query -S "$app") == "tern-desktop: $app" ]] &&
   [[ $(dpkg-query -S "$server") == "tern-desktop: $server" ]]; then
    echo deb
elif [[ -x /usr/bin/pacman ]] &&
     [[ $(pacman -Q tern-desktop) == "tern-desktop $1-1" ]] &&
     [[ $(pacman -Qoq "$app") == tern-desktop ]] &&
     [[ $(pacman -Qoq "$server") == tern-desktop ]]; then
    echo arch
else
    exit 1
fi
