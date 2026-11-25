#!/usr/bin/env bash
# Supply-chain check: do the crates.io packages we build match their upstream
# sources?
#
# 1. Every `gpui-pre-*` 0.3.14 crate vs zed-industries/zed at the commit its
#    description names (f126950).
# 2. The gpui-kit 0.11.0 crates vs longbridge/gpui-kit at the commit recorded
#    in their .cargo_vcs_info.json (tag v0.11.0).
#
# Compares file trees (manifests, lockfiles and licences excluded; manifests
# are renamed on publish) and prints a unified diff for every source file
# that differs. Fetches are shallow and sparse; temp dirs are removed on exit.
# Run `cargo fetch` in spikes/gpui-shell first so the registry sources exist.
set -euo pipefail

ZED_REV=f126950f9d3b62666f97437ae5d4ccac2272c4db
KIT_REV=e97fe438129c5e4ccab504f2e6fafd9a4e396bba # tag v0.11.0
REG=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/index.crates.io-*/ | head -1)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

sparse_fetch() { # url rev dir paths...
  local url=$1 rev=$2 dir=$3; shift 3
  git init -q "$dir"
  git -C "$dir" remote add origin "$url"
  git -C "$dir" sparse-checkout init --cone
  git -C "$dir" sparse-checkout set "$@"
  git -C "$dir" fetch -q --depth 1 --filter=blob:none origin "$rev"
  git -C "$dir" checkout -q FETCH_HEAD
}

EXCL=(--exclude=Cargo.toml --exclude=Cargo.toml.orig --exclude=Cargo.lock
      --exclude=.cargo_vcs_info.json --exclude=.cargo-ok --exclude='LICENSE-*')

compare() { # label package-dir upstream-dir [extra diff args]
  local label=$1 pkg=$2 up=$3; shift 3
  local out
  out=$(diff -rq "${EXCL[@]}" "$@" "$pkg" "$up" 2>&1 || true)
  if [[ -z "$out" ]]; then
    echo "IDENTICAL  $label ($(find "$pkg" -type f | wc -l) files)"
    return
  fi
  echo "DIFFERS    $label"
  echo "$out" | sed "s#$REG##; s#$work/##; s/^/    /"
  # Show the content of every changed source file.
  echo "$out" | sed -n 's/^Files \(.*\) and \(.*\) differ$/\2\t\1/p' |
    while IFS=$'\t' read -r a b; do diff -u "$a" "$b" | sed 's/^/      /' || true; done
}

echo "== gpui-pre 0.3.14 vs zed@${ZED_REV:0:7}"
declare -A ZED=(
  [gpui-pre]=gpui [gpui-pre-apple]=gpui_apple [gpui-pre-collections]=collections
  [gpui-pre-derive-refineable]=refineable/derive_refineable
  [gpui-pre-http-client]=http_client [gpui-pre-ios]=gpui_ios
  [gpui-pre-linux]=gpui_linux [gpui-pre-macos]=gpui_macos
  [gpui-pre-macros]=gpui_macros [gpui-pre-platform]=gpui_platform
  [gpui-pre-refineable]=refineable [gpui-pre-scheduler]=scheduler
  [gpui-pre-shared-string]=gpui_shared_string [gpui-pre-sum-tree]=sum_tree
  [gpui-pre-util]=gpui_util [gpui-pre-web]=gpui_web [gpui-pre-wgpu]=gpui_wgpu
  [gpui-pre-windows]=gpui_windows [gpui-pre-ztracing]=ztracing
  [gpui-pre-ztracing-macro]=ztracing_macro
)
paths=()
for k in "${!ZED[@]}"; do paths+=("crates/${ZED[$k]%%/*}"); done
sparse_fetch https://github.com/zed-industries/zed.git "$ZED_REV" "$work/zed" "${paths[@]}"
for k in $(printf '%s\n' "${!ZED[@]}" | sort); do
  extra=()
  [[ $k == gpui-pre-refineable ]] && extra=(--exclude=derive_refineable)
  compare "$k vs crates/${ZED[$k]}" "$REG/$k-0.3.14" "$work/zed/crates/${ZED[$k]}" "${extra[@]}"
done
if [[ -d $REG/gpui-pre-apple-0.3.14/vendor/gpui/src ]]; then
  for f in "$REG"/gpui-pre-apple-0.3.14/vendor/gpui/src/*; do
    cmp -s "$f" "$work/zed/crates/gpui/src/$(basename "$f")" &&
      echo "IDENTICAL  gpui-pre-apple vendor/gpui/src/$(basename "$f") == crates/gpui/src" ||
      echo "DIFFERS    gpui-pre-apple vendor/gpui/src/$(basename "$f")"
  done
fi

echo "== gpui-kit 0.11.0 crates vs longbridge/gpui-kit@${KIT_REV:0:7}"
sparse_fetch https://github.com/longbridge/gpui-kit.git "$KIT_REV" "$work/kit" crates
for c in gpui-kit gpui-component gpui-component-macros gpui-base gpui-kit-assets; do
  pkg=$REG/$c-0.11.0
  rec=$(sed -n 's/.*"sha1": "\([0-9a-f]*\)".*/\1/p' "$pkg/.cargo_vcs_info.json")
  path=$(sed -n 's/.*"path_in_vcs": "\([^"]*\)".*/\1/p' "$pkg/.cargo_vcs_info.json")
  [[ $rec == "$KIT_REV" ]] || echo "WARNING    $c records commit $rec, not $KIT_REV"
  compare "$c vs $path" "$pkg" "$work/kit/$path"
done
