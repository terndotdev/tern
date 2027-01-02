# How every build and test of the Go helper (tailnet/) runs Go. Source it.
# It sets `tailnet_tags`, what Tailscale is built without (tailnet/tags.txt).
#
# tailnet/go.mod alone says which version of Go that is. TERN_GO names its program
# (default: go on PATH), and nothing here downloads another.

tailnet_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/tailnet"
tailnet_go="${TERN_GO:-$(command -v go || true)}"
tailnet_version="$(sed -n 's/^go //p' "$tailnet_root/go.mod" | tr -d '\r')"
if [[ -z "$tailnet_go" ]]; then
	echo "No go on PATH. Install Go $tailnet_version (https://go.dev/dl), or name it in TERN_GO." >&2
	exit 1
fi
# The helper needs no C toolchain. go.sum has the checksums of its modules, and no build changes
# go.mod or go.sum.
export CGO_ENABLED=0 GOTOOLCHAIN=local GOWORK=off GOFLAGS=-mod=readonly
if [[ "$("$tailnet_go" env GOVERSION)" != "go$tailnet_version" ]]; then
	echo "$tailnet_go is $("$tailnet_go" env GOVERSION). The helper is built with Go $tailnet_version (tailnet/go.mod). Name that one in TERN_GO." >&2
	exit 1
fi
# The tests start `go` themselves.
PATH="$(cd "$(dirname "$tailnet_go")" && pwd):$PATH"
export PATH
tailnet_tags="$(sed -e 's/\r$//' -e '/^#/d' -e '/^$/d' "$tailnet_root/tags.txt" | paste -sd, -)"
