# Prints the file of the helper in the folder $1, for the source whose hash is $2.
# With `build` as $3 it compiles the source on its input when there is none yet,
# and else it ends with 3 then. tern-server runs it on the simulator's Mac.
set -eu
umask 077
mkdir -p "$1"
cd "$1"
folder=$(pwd -P)
name=language-helper-$2

# Whether $1 is a $2 (`d` or `f`) of this user's that no other user can touch. A
# link is neither.
private() {
	[ -n "$(find "$1" -prune -type "$2" -user "$(id -u)" -perm 700 2>/dev/null)" ]
}

# A folder from before, or one somebody else made, is not one to run a program of.
if ! private . d; then
	echo "$folder is not a folder of this user's alone" >&2
	exit 1
fi
if private "$name" f; then
	printf '%s\n' "$folder/$name"
	exit
fi
[ "${3:-}" = build ] || exit 3

# The processor, also where this shell runs under Rosetta.
case $(/usr/sbin/sysctl -n hw.optional.arm64 2>/dev/null || true) in
1) processor=arm64 ;;
*) processor=x86_64 ;;
esac
new=$(mktemp ./.new.XXXXXX)
trap 'rm -f "$new"' EXIT
xcrun --sdk iphonesimulator clang -x c - -O2 -target "$processor-apple-ios15.0-simulator" \
	-framework CoreFoundation -o "$new"
chmod 700 "$new"
# A name that holds no file of its own is free now, and a whole file takes it at once.
rm -rf "./$name"
mv -f "$new" "$name"
# The ones of other sources, and what a build that was stopped left.
find . -type f -name 'language-helper-*' ! -name "$name" -exec rm -f {} +
find . -type f -name '.new.*' -mmin +60 -exec rm -f {} +
printf '%s\n' "$folder/$name"
