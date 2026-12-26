#!/bin/sh
# Check every crate on its own. A workspace build turns on the features any member
# asks for, which hides a crate that forgot to ask for one it needs.
#
# murk-gui needs Qt, so it is only compiled with --gui.
set -eu
cd "$(dirname "$0")/.."

crates="murk-proto murk-core murk-config murk-store murk-script murk-dcc murk-client
murk-shared murk-files murk-push murk-media murk-update murk-desktop murk-tui murk-mcp"
known="$crates murk-gui"

case "${1:-}" in
    --gui) crates=$known ;;
    "") ;;
    *) echo "usage: $0 [--gui]" >&2; exit 2 ;;
esac

# A new crate must not be left out unnoticed.
for dir in crates/*/; do
    name=$(basename "$dir")
    case " $(echo $known) " in
        *" $name "*) ;;
        *) echo "$name is missing from $0" >&2; exit 1 ;;
    esac
done

for c in $crates; do
    echo "== $c"
    cargo check --locked -p "$c"
    cargo check --locked -p "$c" --tests
done

# These open their own connections, so they must still get the sockets feature.
for c in murk-tui murk-gui murk-mcp; do
    tree=$(cargo tree --locked -p "$c" -e normal --prefix none)
    if ! printf '%s\n' "$tree" | grep -q '^tokio-rustls '; then
        echo "$c lost murk-core's sockets feature: no tokio-rustls in its graph" >&2
        exit 1
    fi
done
echo "every crate checks on its own"
