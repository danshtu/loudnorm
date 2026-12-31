#!/usr/bin/env bash
# Pinned AppImage tooling for cargo-packager (app-build.yml, so also release.yml).
#
# cargo-packager 0.11.8 downloads its AppImage tools only when they are not
# already in its cache, and it downloads them unpinned: linuxdeploy from a
# mutable mirror tag, and the AppImage plugin from linuxdeploy's
# "continuous" release (an upstream rebuild broke run 1 of P6's app-build).
# The plugin's appimagetool in turn downloads the AppImage runtime from
# "continuous" unless it is given one (LDAI_RUNTIME_FILE).
#
# This script fills the cache with fixed versions instead, each checked
# against its SHA-256, and prints the LDAI_RUNTIME_FILE line to export.
#
#   .github/scripts/appimage-tools.sh <cache dir>
#   (cargo-packager's cache dir is ${XDG_CACHE_HOME:-~/.cache}/.cargo-packager/AppImage)
#
# To bump a tool: pick a tagged (not "continuous") release, download the
# asset, put its URL and `sha256sum` here, and run app-build.yml.
set -euo pipefail

dir="${1:?usage: appimage-tools.sh <cache dir>}"
mkdir -p "$dir"

# name in cargo-packager's cache | version | URL | SHA-256
TOOLS=(
    # AppRun: the old (pre-type2) AppRun that cargo-packager uses. Mode 0755,
    # not cargo-packager's 0764: the AppImage plugin refuses an AppRun that
    # others cannot execute.
    "AppRun-x86_64|tauri-apps apprun-old (2025-07-20)|https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64|f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f"
    "linuxdeploy-x86_64.AppImage|linuxdeploy 1-alpha-20251107-1|https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage|c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"
    "linuxdeploy-plugin-appimage.AppImage|linuxdeploy-plugin-appimage 1-alpha-20250213-1|https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage|992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3"
    # The AppImage runtime (type 2, static, no libfuse2 needed on the user's
    # machine), passed to appimagetool through LDAI_RUNTIME_FILE.
    "runtime-x86_64|AppImage type2-runtime 20251108|https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64|2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
)

for entry in "${TOOLS[@]}"; do
    IFS='|' read -r name version url sha <<<"$entry"
    tmp="$dir/.$name.download"
    curl -fsSL --retry 3 --retry-all-errors -o "$tmp" "$url"
    got="$(sha256sum "$tmp" | awk '{print $1}')"
    if [[ "$got" != "$sha" ]]; then
        rm -f "$tmp"
        echo "::error::$name ($version): SHA-256 $got, expected $sha ($url)" >&2
        exit 1
    fi
    chmod 755 "$tmp"
    mv -f "$tmp" "$dir/$name"
    echo "pinned $name = $version, sha256 $sha" >&2
done

echo "LDAI_RUNTIME_FILE=$dir/runtime-x86_64"
