#!/usr/bin/env bash
# Build the minimal LGPL FFmpeg (ffmpeg + ffprobe) for one target.
#
# usage: engine/build-ffmpeg.sh --target <triple> [--out DIR] [--work DIR] [--jobs N]
#        engine/build-ffmpeg.sh --list-sources   (tarball names pinned in the lock)
#
# Targets (the keys the app uses; see engine/engine.lock.toml):
#   x86_64-unknown-linux-gnu  built with musl, fully static. Runs inside an
#                             Alpine container unless already on a musl host.
#   x86_64-pc-windows-msvc    cross-compiled with mingw-w64 on Linux.
#   aarch64-apple-darwin      on macOS (clang -arch arm64), min macOS 11.0.
#   x86_64-apple-darwin       on macOS (clang -arch x86_64), min macOS 11.0.
#
# Every source tarball (FFmpeg, lame, libogg, libvorbis, opus) is pinned by
# URL and SHA-256 in engine.lock.toml; a hash mismatch aborts the build. No C
# source is patched; the only edits to the unpacked trees are the libvorbis
# `configure` sed and LAME's config.guess/config.sub swap, below. The
# external libs are built as static archives and linked into the executables,
# so the binaries depend on OS system libraries only.
#
# The licence is LGPL-2.1-or-later. This script never passes --enable-gpl,
# --enable-version3 or --enable-nonfree, and fails if FFmpeg's configure
# reports any licence other than "LGPL version 2.1 or later".
#
# Outputs in --out (default: target/engine-dist):
#   ffmpeg-<triple>[.exe], ffprobe-<triple>[.exe], buildinfo-<triple>.txt
set -euo pipefail

ENGINE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$ENGINE_DIR/.." && pwd)"
LOCK="$ENGINE_DIR/engine.lock.toml"

# Alpine image for the static musl Linux build, pinned by index digest
# (alpine 3.24: musl 1.2.6, gcc 15.2.0).
ALPINE_IMAGE="alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf"
MACOS_MIN="11.0"

TARGET=""
OUT_DIR="$REPO_DIR/target/engine-dist"
WORK_DIR="$REPO_DIR/target/engine-build"
JOBS=""
LIST_SOURCES=""

die() { echo "build-ffmpeg: error: $*" >&2; exit 1; }
log() { echo "==> $*" >&2; }

usage() {
    sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//'
    exit "${1:-1}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --target) TARGET="${2:?}"; shift 2 ;;
        --out) OUT_DIR="${2:?}"; shift 2 ;;
        --work) WORK_DIR="${2:?}"; shift 2 ;;
        --jobs) JOBS="${2:?}"; shift 2 ;;
        --list-sources) LIST_SOURCES=1; shift ;;
        -h|--help) usage 0 ;;
        *) die "unknown argument: $1" ;;
    esac
done
if [[ -z "$JOBS" ]]; then
    JOBS="$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 2)"
fi

# --- engine.lock.toml reader ------------------------------------------------
# lock_get <table> <key>: the string value of `key` in `[table]`.
lock_get() {
    local table="$1" key="$2" v
    v="$(awk -v table="[$1]" -v key="$2" '
        /^[[:space:]]*\[/ { gsub(/[[:space:]]/, ""); in_t = ($0 == table); next }
        in_t {
            line = $0
            sub(/^[[:space:]]*/, "", line)
            if (index(line, key) == 1) {
                rest = substr(line, length(key) + 1)
                if (rest ~ /^[[:space:]]*=/) {
                    sub(/^[[:space:]]*=[[:space:]]*"/, "", rest)
                    sub(/".*$/, "", rest)
                    print rest
                    exit
                }
            }
        }' "$LOCK")"
    [[ -n "$v" ]] || die "engine.lock.toml: missing [$table] $key"
    printf '%s' "$v"
}

SOURCE_TABLES=(ffmpeg libs.lame libs.libogg libs.libvorbis libs.opus)
if [[ -n "$LIST_SOURCES" ]]; then
    for t in "${SOURCE_TABLES[@]}"; do
        u="$(lock_get "$t" url)"
        echo "${u##*/}"
    done
    exit 0
fi
[[ -n "$TARGET" ]] || usage 1

# Reproducible builds: a fixed clock for every tool that reads one (GCC's
# __DATE__/__TIME__, archivers). 1980-01-01T00:00:00Z. Added after
# engine-ffmpeg-9.1-r2; takes effect from the next engine revision.
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-315532800}"

# --- target setup -------------------------------------------------------------
EXE=""
case "$TARGET" in
    x86_64-unknown-linux-gnu)
        [[ "$(uname -s)" == Linux ]] || die "$TARGET must be built on Linux"
        if ! { ldd --version 2>&1 || true; } | grep -qi musl; then
            # Not a musl host: re-run this script inside Alpine.
            command -v docker >/dev/null || die "$TARGET needs a musl host or docker"
            log "re-running inside $ALPINE_IMAGE"
            rel_out="$(realpath -m --relative-to="$REPO_DIR" "$OUT_DIR")"
            rel_work="$(realpath -m --relative-to="$REPO_DIR" "$WORK_DIR")"
            [[ "$rel_out" != ..* && "$rel_work" != ..* ]] \
                || die "--out and --work must be inside the repo for the container build"
            # Create them as the host user, so the container (root) does not
            # leave root-owned parents such as target/ behind.
            mkdir -p "$OUT_DIR" "$WORK_DIR"
            exec docker run --rm \
                -v "$REPO_DIR:/repo" -w /repo \
                -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
                "$ALPINE_IMAGE" sh -euc "
                    trap 'chown -R \"\$HOST_UID:\$HOST_GID\" /repo/$rel_out /repo/$rel_work' EXIT
                    apk add --no-cache bash build-base nasm pkgconf perl xz curl coreutils diffutils >/dev/null
                    bash engine/build-ffmpeg.sh --target '$TARGET' --out '/repo/$rel_out' --work '/repo/$rel_work' --jobs '$JOBS'
                "
        fi
        HOST_TRIPLE="x86_64-linux-musl"
        BUILD_TRIPLE="$HOST_TRIPLE"
        export CC=gcc
        CFLAGS_T="-O2"
        LDFLAGS_T="-static"
        FF_ARGS=(--target-os=linux --arch=x86_64 --cc=gcc
                 --extra-ldflags=-static --extra-ldexeflags=-static)
        ;;
    x86_64-pc-windows-msvc)
        [[ "$(uname -s)" == Linux ]] || die "$TARGET is cross-compiled on Linux"
        HOST_TRIPLE="x86_64-w64-mingw32"
        BUILD_TRIPLE="$(gcc -dumpmachine)"
        command -v "$HOST_TRIPLE-gcc" >/dev/null || die "missing $HOST_TRIPLE-gcc (mingw-w64)"
        export CC="$HOST_TRIPLE-gcc" AR="$HOST_TRIPLE-ar" RANLIB="$HOST_TRIPLE-ranlib" STRIP="$HOST_TRIPLE-strip"
        # No _FORTIFY_SOURCE / stack protector: both pull in libssp-0.dll on mingw.
        CFLAGS_T="-O2 -U_FORTIFY_SOURCE -fno-stack-protector"
        # --no-insert-timestamp: GNU ld writes the link time into the PE
        # header by default, the only difference between two builds of
        # engine-ffmpeg-9.1-r2 (D-23). Added after r2; takes effect from the
        # next engine revision.
        LDFLAGS_T="-static -static-libgcc -Wl,--no-insert-timestamp"
        EXE=".exe"
        FF_ARGS=(--enable-cross-compile --target-os=mingw32 --arch=x86_64
                 --cross-prefix="$HOST_TRIPLE-"
                 "--extra-ldflags=-static -static-libgcc -Wl,--no-insert-timestamp" --extra-ldexeflags=-static)
        ;;
    aarch64-apple-darwin|x86_64-apple-darwin)
        [[ "$(uname -s)" == Darwin ]] || die "$TARGET must be built on macOS"
        if [[ "$TARGET" == aarch64-* ]]; then
            ARCH_FLAG="arm64"; FF_ARCH="aarch64"; HOST_TRIPLE="aarch64-apple-darwin"
        else
            ARCH_FLAG="x86_64"; FF_ARCH="x86_64"; HOST_TRIPLE="x86_64-apple-darwin"
            command -v nasm >/dev/null || die "missing nasm (brew install nasm)"
        fi
        case "$(uname -m)" in
            arm64) BUILD_TRIPLE="aarch64-apple-darwin" ;;
            *) BUILD_TRIPLE="x86_64-apple-darwin" ;;
        esac
        export MACOSX_DEPLOYMENT_TARGET="$MACOS_MIN"
        export CC="clang -arch $ARCH_FLAG -mmacosx-version-min=$MACOS_MIN"
        CFLAGS_T="-O2"
        LDFLAGS_T=""
        FF_ARGS=(--target-os=darwin --arch="$FF_ARCH" --cc="$CC"
                 "--extra-cflags=-mmacosx-version-min=$MACOS_MIN"
                 "--extra-ldflags=-mmacosx-version-min=$MACOS_MIN")
        if [[ "$BUILD_TRIPLE" != "$HOST_TRIPLE" ]]; then
            FF_ARGS+=(--enable-cross-compile)
        fi
        ;;
    *) die "unsupported target: $TARGET" ;;
esac

if command -v sha256sum >/dev/null; then
    sha256() { sha256sum "$1" | awk '{print $1}'; }
else
    sha256() { shasum -a 256 "$1" | awk '{print $1}'; }
fi

SRC_DIR="$WORK_DIR/src"            # verified tarballs (shared by all targets)
TDIR="$WORK_DIR/$TARGET"           # per-target build tree
PREFIX="$TDIR/prefix"              # static libs + headers + .pc files
mkdir -p "$SRC_DIR" "$OUT_DIR"
rm -rf "$TDIR"
mkdir -p "$TDIR" "$PREFIX"

# fetch <table>: download (url, then mirror), verify SHA-256, print the path.
fetch() {
    local table="$1" url mirror sum file
    url="$(lock_get "$table" url)"
    sum="$(lock_get "$table" sha256)"
    mirror="$(lock_get "$table" mirror 2>/dev/null || true)"
    file="$SRC_DIR/$(basename "$url")"
    if [[ -f "$file" && "$(sha256 "$file")" == "$sum" ]]; then
        printf '%s' "$file"; return
    fi
    rm -f "$file"
    local u
    for u in "$url" $mirror; do
        log "downloading $u"
        if curl -fsSL --retry 3 --retry-delay 5 --connect-timeout 30 --max-time 600 -o "$file.part" "$u"; then
            if [[ "$(sha256 "$file.part")" == "$sum" ]]; then
                mv "$file.part" "$file"
                printf '%s' "$file"; return
            fi
            echo "build-ffmpeg: SHA-256 MISMATCH for $u" >&2
            echo "  expected $sum" >&2
            echo "  got      $(sha256 "$file.part")" >&2
            rm -f "$file.part"
            exit 1
        fi
    done
    die "could not download $table"
}

# unpack <tarball>: extract into $TDIR, print the source dir.
unpack() {
    local tarball="$1" dir
    dir="$(tar -tf "$tarball" | awk -F/ 'NR == 1 { print $1 }')"
    tar -xf "$tarball" -C "$TDIR"
    printf '%s' "$TDIR/$dir"
}

export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
export PKG_CONFIG_PATH=""
AUTOCONF_COMMON=(--prefix="$PREFIX" --host="$HOST_TRIPLE" --build="$BUILD_TRIPLE"
                 --disable-shared --enable-static)
LIB_CFLAGS="$CFLAGS_T -I$PREFIX/include"
LIB_LDFLAGS="$LDFLAGS_T -L$PREFIX/lib"

# --- external libs ----------------------------------------------------------
log "[$TARGET] libogg"
tarball="$(fetch libs.libogg)"
OGG_SRC="$(unpack "$tarball")"
( cd "$OGG_SRC" && ./configure "${AUTOCONF_COMMON[@]}" CFLAGS="$LIB_CFLAGS" LDFLAGS="$LIB_LDFLAGS" >/dev/null \
    && make -j"$JOBS" >/dev/null && make install >/dev/null )

log "[$TARGET] libvorbis"
tarball="$(fetch libs.libvorbis)"
VORBIS_SRC="$(unpack "$tarball")"
# libvorbis 1.3.7 adds -force_cpusubtype_ALL on Darwin, which Apple's
# current linker rejects.
sed -i.orig 's/-force_cpusubtype_ALL//g' "$VORBIS_SRC/configure"
( cd "$VORBIS_SRC" && ./configure "${AUTOCONF_COMMON[@]}" --with-ogg="$PREFIX" --disable-docs --disable-examples \
    CFLAGS="$LIB_CFLAGS" LDFLAGS="$LIB_LDFLAGS" >/dev/null \
    && make -j"$JOBS" >/dev/null && make install >/dev/null )

log "[$TARGET] opus"
tarball="$(fetch libs.opus)"
OPUS_SRC="$(unpack "$tarball")"
( cd "$OPUS_SRC" && ./configure "${AUTOCONF_COMMON[@]}" --disable-doc --disable-extra-programs \
    --disable-stack-protector CFLAGS="$LIB_CFLAGS" LDFLAGS="$LIB_LDFLAGS" >/dev/null \
    && make -j"$JOBS" >/dev/null && make install >/dev/null )

log "[$TARGET] lame"
tarball="$(fetch libs.lame)"
LAME_SRC="$(unpack "$tarball")"
# lame 3.100 ships a 2015 config.guess/config.sub; use libogg's current ones
# so aarch64-apple-darwin and x86_64-linux-musl are recognised.
cp "$OGG_SRC/config.guess" "$OGG_SRC/config.sub" "$LAME_SRC/"
( cd "$LAME_SRC" && ./configure "${AUTOCONF_COMMON[@]}" --disable-frontend --disable-decoder \
    --disable-gtktest --disable-analyzer-hooks \
    CFLAGS="$LIB_CFLAGS" LDFLAGS="$LIB_LDFLAGS" >/dev/null \
    && make -j"$JOBS" >/dev/null && make install >/dev/null )

# --- FFmpeg -----------------------------------------------------------------
FF_VERSION="$(lock_get ffmpeg version)"
log "[$TARGET] FFmpeg $FF_VERSION"
tarball="$(fetch ffmpeg)"
FF_SRC="$(unpack "$tarball")"
[[ "$(cat "$FF_SRC/RELEASE" 2>/dev/null || true)" == "$FF_VERSION" ]] \
    || die "FFmpeg source RELEASE does not match the lock ($FF_VERSION)"

join() { local IFS=,; echo "$*"; }
# Every PCM layout is both decoded and encoded, so lossless output can keep
# the source's exact sample format.
PCM=(pcm_u8 pcm_s8 pcm_s16le pcm_s16be pcm_s24le pcm_s24be pcm_s32le pcm_s32be
     pcm_f32le pcm_f32be pcm_f64le pcm_f64be pcm_alaw pcm_mulaw)

# shellcheck disable=SC2054 # comma-separated component lists are intended
FF_CONFIG=(
    --prefix="$PREFIX"
    --disable-everything --disable-autodetect --disable-network --disable-doc
    --disable-ffplay --enable-ffprobe --enable-small --disable-debug
    --disable-shared --enable-static --disable-swscale --enable-swresample
    --enable-libmp3lame --enable-libopus --enable-libvorbis
    --pkg-config=pkg-config --pkg-config-flags=--static
    "--extra-cflags=-I$PREFIX/include" "--extra-ldflags=-L$PREFIX/lib"
    --enable-protocol=file,pipe
    --enable-demuxer=wav,aiff,flac,mp3,mov,aac,ogg,asf
    --enable-muxer=wav,aiff,flac,mp3,ipod,mp4,adts,ogg,opus,asf,null
    --enable-decoder="$(join "${PCM[@]}" flac alac aac mp3 mp3float vorbis opus wmav1 wmav2)"
    --enable-encoder="$(join "${PCM[@]}" flac alac aac libmp3lame libopus libvorbis wmav2)"
    --enable-parser=aac,flac,mpegaudio,opus,vorbis
    --enable-filter=loudnorm,aresample,aformat,anull,abuffer,abuffersink,volume,sine,anoisesrc,atrim,apad,amix
    --enable-indev=lavfi
    "${FF_ARGS[@]}"
)

for forbidden in --enable-gpl --enable-version3 --enable-nonfree; do
    for a in "${FF_CONFIG[@]}"; do
        [[ "$a" != "$forbidden" ]] || die "forbidden configure flag $forbidden"
    done
done

CONF_LOG="$TDIR/ffmpeg-configure.txt"
( cd "$FF_SRC" && ./configure "${FF_CONFIG[@]}" ) >"$CONF_LOG" 2>&1 || {
    tail -n 60 "$FF_SRC/ffbuild/config.log" >&2 || true
    cat "$CONF_LOG" >&2
    die "FFmpeg configure failed"
}
grep -q '^License: LGPL version 2.1 or later$' "$CONF_LOG" \
    || { cat "$CONF_LOG" >&2; die "FFmpeg licence is not LGPL 2.1 or later"; }

( cd "$FF_SRC" && make -j"$JOBS" >/dev/null )

# `ffmpeg`/`ffprobe` are the stripped copies of `ffmpeg_g`/`ffprobe_g`.
for prog in ffmpeg ffprobe; do
    cp "$FF_SRC/$prog$EXE" "$OUT_DIR/$prog-$TARGET$EXE"
    chmod 755 "$OUT_DIR/$prog-$TARGET$EXE"
done

{
    echo "target: $TARGET (built as $HOST_TRIPLE on $BUILD_TRIPLE)"
    echo "ffmpeg: $FF_VERSION $(lock_get ffmpeg sha256)"
    for lib in lame libogg libvorbis opus; do
        echo "$lib: $(lock_get "libs.$lib" version) $(lock_get "libs.$lib" sha256)"
    done
    echo "compiler: $($CC --version 2>&1 | head -1)"
    echo "SOURCE_DATE_EPOCH: $SOURCE_DATE_EPOCH"
    # Toolchain runtime packages linked into the binaries (see LICENSES/README.md).
    if command -v apk >/dev/null; then
        echo "runtime packages: $(apk list -I musl libgcc 2>/dev/null | awk '{print $1}' | tr '\n' ' ')"
    elif [[ "$TARGET" == *windows* ]] && command -v dpkg-query >/dev/null; then
        echo "runtime packages: $(dpkg-query -W -f='${Package}=${Version} ' mingw-w64-x86-64-dev gcc-mingw-w64-x86-64-win32 2>/dev/null)"
    fi
    grep -E '^(License|install prefix|source path|C compiler|ARCH)' "$CONF_LOG" || true
    echo "configure:"
    printf '  %s\n' "${FF_CONFIG[@]}"
    for prog in ffmpeg ffprobe; do
        f="$OUT_DIR/$prog-$TARGET$EXE"
        echo "$prog-$TARGET$EXE: $(wc -c <"$f" | tr -d ' ') bytes, sha256 $(sha256 "$f")"
    done
} >"$OUT_DIR/buildinfo-$TARGET.txt"

cat "$OUT_DIR/buildinfo-$TARGET.txt" >&2
log "done: $OUT_DIR"
