#!/usr/bin/env bash
# THIRD-PARTY-LICENSES.txt: the licence notices of every Rust crate linked
# into the app (configuration in about.toml, template in
# app/packaging/third-party-licenses.hbs). Every package ships it next to the
# engine's LICENSES folder, and every release attaches it.
#
#   .github/scripts/third-party-licenses.sh           regenerate the file
#   .github/scripts/third-party-licenses.sh --check   fail if it is out of date
#
# Needs cargo-about at exactly the version below (another version can render
# differently): cargo install --locked cargo-about@0.9.3 --features cli
set -euo pipefail
CARGO_ABOUT_VERSION=0.9.3

cd "$(dirname "$0")/../.."
have="$(cargo about --version 2>/dev/null || true)"
[[ "$have" == "cargo-about $CARGO_ABOUT_VERSION" ]] \
    || { echo "::error::need cargo-about $CARGO_ABOUT_VERSION, found '${have:-none}'" >&2; exit 1; }

# Offline and locked: the texts come only from the published crates, so the
# output depends on Cargo.lock alone.
cargo fetch --locked >/dev/null
gen() { cargo about generate --frozen -m app/Cargo.toml app/packaging/third-party-licenses.hbs -o "$1"; }

if [[ "${1:-}" == --check ]]; then
    tmp="$(mktemp)"
    trap 'rm -f "$tmp"' EXIT
    gen "$tmp"
    if ! cmp -s THIRD-PARTY-LICENSES.txt "$tmp"; then
        echo "::error::THIRD-PARTY-LICENSES.txt is out of date with Cargo.lock; run .github/scripts/third-party-licenses.sh and commit it" >&2
        diff -u THIRD-PARTY-LICENSES.txt "$tmp" | head -60 >&2 || true
        exit 1
    fi
    echo "THIRD-PARTY-LICENSES.txt is up to date ($(grep -c '^  - ' THIRD-PARTY-LICENSES.txt) crate entries)"
else
    gen THIRD-PARTY-LICENSES.txt
fi
