#!/bin/sh
# A front end with its own transport must not pull in our TLS: build what such a
# front end uses without murk-core's `sockets` feature, and look at what came along.
set -eu
cd "$(dirname "$0")/.."

cargo build --locked -p murk-shared

tree=$(cargo tree --locked -p murk-shared -e normal --prefix none)
if found=$(printf '%s\n' "$tree" | grep -E '^(tokio-rustls|ring|rustls|rustls-native-certs) '); then
    echo "murk-shared depends on TLS crates without the sockets feature:" >&2
    printf '%s\n' "$found" | sort -u >&2
    exit 1
fi
echo "murk-shared builds without sockets"
