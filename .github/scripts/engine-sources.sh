#!/usr/bin/env bash
# The engine source bundle attached to every Loudnorm release (D-26).
#
#   .github/scripts/engine-sources.sh <out dir> <app version>
#   (needs gh with read access to this repo: GH_TOKEN in CI)
#
# Writes <out dir>/Loudnorm-<version>-engine-sources.tar, the exact
# corresponding source of the ffmpeg/ffprobe executables in the packages:
#   - the five upstream source tarballs (FFmpeg, LAME, libogg, libvorbis, Opus);
#   - build-ffmpeg.sh and engine.lock.toml as attached to the engine release
#     that built the shipped binaries (the repository's copies can be newer);
#   - that release's buildinfo-<triple>.txt files (toolchain package
#     versions) and its SHA256SUMS;
#   - engine/LICENSES/ as shipped inside the packages.
#
# Every file is checked first: the tarballs against engine/engine.lock.toml,
# everything downloaded against the engine release's SHA256SUMS, and the
# binary hashes in that SHA256SUMS against the lock, which proves these are
# the sources of the very binaries the app pins. The tar is reproducible
# (sorted names, fixed owner and mtime); the tarballs inside are already
# compressed, so it is not compressed again.
set -euo pipefail

out="${1:?usage: engine-sources.sh <out dir> <app version>}"
version="${2:?usage: engine-sources.sh <out dir> <app version>}"
repo="$(cd "$(dirname "$0")/../.." && pwd)"
lock="$repo/engine/engine.lock.toml"

# Reads the lock with tomllib. `release_tag`, `sources` (name sha256) or
# `binaries` (asset sha256).
lockq() {
    python3 - "$lock" "$1" <<'PY'
import sys, tomllib, posixpath
d = tomllib.load(open(sys.argv[1], "rb"))
what = sys.argv[2]
if what == "release_tag":
    print(d["ffmpeg"]["release_tag"])
elif what == "sources":
    for s in [d["ffmpeg"], *d["libs"].values()]:
        print(posixpath.basename(s["url"]), s["sha256"])
elif what == "binaries":
    for t in d["targets"].values():
        for k in ("ffmpeg", "ffprobe"):
            if len(t[f"{k}_sha256"]) != 64:
                sys.exit(f"lock has no {k} hash for {t[k + '_asset']}")
            print(t[f"{k}_asset"], t[f"{k}_sha256"])
PY
}

tag="$(lockq release_tag)"
name="Loudnorm-$version-engine-sources"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
dl="$work/download"
dest="$work/$name"
mkdir -p "$dl" "$dest" "$out"

# The tarball names come from the lock; build-ffmpeg.sh --list-sources must
# agree with it.
mapfile -t sources < <(lockq sources)
listed="$("$repo/engine/build-ffmpeg.sh" --list-sources | sort)"
test "$listed" = "$(printf '%s\n' "${sources[@]}" | awk '{print $1}' | sort)" \
    || { echo "::error::build-ffmpeg.sh --list-sources disagrees with engine.lock.toml" >&2; exit 1; }

patterns=(--pattern SHA256SUMS --pattern build-ffmpeg.sh --pattern engine.lock.toml --pattern 'buildinfo-*.txt')
for s in "${sources[@]}"; do patterns+=(--pattern "${s%% *}"); done
gh release download "$tag" --dir "$dl" "${patterns[@]}"

# 1. Everything downloaded is what the engine release lists.
(cd "$dl" && for f in *; do
    [[ "$f" == SHA256SUMS ]] && continue
    grep -q "  $f\$" SHA256SUMS || { echo "::error::$f is not in $tag's SHA256SUMS" >&2; exit 1; }
done && sha256sum -c --ignore-missing --quiet SHA256SUMS)

# 2. The tarballs are the ones the lock pins.
for s in "${sources[@]}"; do
    f="${s%% *}" want="${s##* }"
    got="$(sha256sum "$dl/$f" | awk '{print $1}')"
    test "$got" = "$want" || { echo "::error::$f: SHA-256 $got, lock says $want" >&2; exit 1; }
done

# 3. The binaries that release built are the ones the app pins and ships.
while read -r asset want; do
    got="$(awk -v a="$asset" '$2 == a || $2 == "*" a {print $1}' "$dl/SHA256SUMS")"
    test "$got" = "$want" || { echo "::error::$tag's $asset is $got, the lock pins $want" >&2; exit 1; }
done < <(lockq binaries)

cp "$dl"/* "$dest/"
cp -R "$repo/engine/LICENSES" "$dest/LICENSES"
cat >"$dest/README.txt" <<EOF
Loudnorm $version: corresponding source of the bundled FFmpeg engine
=====================================================================

The ffmpeg and ffprobe executables inside every Loudnorm $version package
were built from exactly these files, by engine release $tag.

  *.tar.gz, *.tar.xz      upstream source tarballs, unmodified; their SHA-256
                          values are in engine.lock.toml and SHA256SUMS
  build-ffmpeg.sh         the build script: every configure flag, and the only
                          two build-system adjustments (see LICENSES/SOURCE-OFFER.md)
  engine.lock.toml        versions, URLs and SHA-256 of the tarballs
  buildinfo-<triple>.txt  compiler and runtime package versions per target
  SHA256SUMS              SHA-256 of these files and of the built binaries
  LICENSES/               the licence texts shipped with the app

Rebuild from these files alone (the script finds the tarballs and does not
download them again; <triple> is listed in engine.lock.toml):

  mkdir -p work/engine work/target/engine-build/src
  cp build-ffmpeg.sh engine.lock.toml work/engine/
  cp *.tar.gz *.tar.xz work/target/engine-build/src/
  cd work && bash engine/build-ffmpeg.sh --target <triple>

The binaries land in work/target/engine-dist/. See LICENSES/SOURCE-OFFER.md
for the build hosts each target needs.

The engine is licensed under the GNU LGPL 2.1 or later (LICENSES/LGPL-2.1.txt).
EOF

tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --format=gnu \
    -C "$work" -cf "$out/$name.tar" "$name"
echo "$out/$name.tar ($(wc -c <"$out/$name.tar") bytes) from $tag:" >&2
tar -tvf "$out/$name.tar" >&2
