#!/usr/bin/env bash
# Stage a release build of Caliburn into an FHS tree that every package format is cut from.
#
#   scripts/package-stage.sh <stage-dir>
#
# Layout produced:
#   usr/lib/caliburn/            caliburn + the complete CEF runtime (libcef.so, *.pak, icudtl.dat, locales/ ...)
#   usr/bin/caliburn             symlink to ../lib/caliburn/caliburn (the binary resolves $ORIGIN through it)
#   usr/share/applications/   caliburn.desktop
#   usr/share/icons/hicolor/  32..512 PNGs and the scalable SVG
#   usr/share/polkit-1/actions/  the action behind "unlock your saved passwords"
#   usr/share/licenses/caliburn/ LICENSE
#   usr/share/doc/caliburn/      README.md, CEF-CREDITS.html
#
# Environment:
#   CALIBURN_BIN   binary to ship                 (default: target/release/caliburn)
#   CEF_DIR     CEF distribution to bundle     (default: found under $CEF_PATH, default target/cef)
#   STRIP_CEF   1 = strip libcef.so, 0 = keep  (default: 1; shrinks it from ~1.5 GB to ~285 MB)
set -euo pipefail

if [[ $# -ne 1 ]]; then
    echo "usage: $0 <stage-dir>" >&2
    exit 2
fi
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
stage=$1
bin=${CALIBURN_BIN:-$root/target/release/caliburn}
strip_cef=${STRIP_CEF:-1}

[[ -x $bin ]] || { echo "error: $bin not found; run 'cargo build --release' first" >&2; exit 1; }

# --- locate the CEF distribution -------------------------------------------------------------
find_cef() {
    if [[ -n ${CEF_DIR:-} ]]; then
        echo "$CEF_DIR"
        return
    fi
    local base=${CEF_PATH:-$root/target/cef} version dir
    version=$(sed -n 's/^const CEF_VERSION: &str = "\(.*\)";/\1/p' "$root/build.rs")
    for dir in "$base/$version/cef_linux_x86_64" "$base/cef_linux_x86_64" "$base"; do
        if [[ -f $dir/libcef.so ]]; then
            echo "$dir"
            return
        fi
    done
    return 1
}
cef=$(find_cef) || { echo "error: no CEF distribution found (set CEF_DIR or CEF_PATH)" >&2; exit 1; }
[[ -f $cef/libcef.so ]] || { echo "error: $cef/libcef.so is missing" >&2; exit 1; }
echo "==> bundling CEF from $cef"

rm -rf "$stage"
lib=$stage/usr/lib/caliburn
install -d "$lib" "$stage/usr/bin" "$stage/usr/share/applications" "$stage/usr/share/licenses/caliburn" "$stage/usr/share/doc/caliburn"

install -m 755 "$bin" "$lib/caliburn"
ln -s ../lib/caliburn/caliburn "$stage/usr/bin/caliburn"

# --- CEF runtime -----------------------------------------------------------------------------
# Everything Chromium loads at run time. Headers, CMake files, the wrapper sources and the
# setuid chrome-sandbox are left out: Caliburn uses the user-namespace sandbox, and does not
# start where that one cannot run.
shopt -s nullglob
runtime=()
for f in "$cef"/*.so "$cef"/*.so.* "$cef"/*.pak "$cef"/*.bin "$cef"/*.dat "$cef"/*.json; do
    case $(basename "$f") in
        archive.json) ;;
        *) runtime+=("$f") ;;
    esac
done
shopt -u nullglob
for f in "${runtime[@]}"; do
    case $(basename "$f") in
        *.so | *.so.*) install -m 755 "$f" "$lib/" ;;
        *) install -m 644 "$f" "$lib/" ;;
    esac
done
[[ -d $cef/locales ]] || { echo "error: $cef/locales is missing" >&2; exit 1; }
install -d "$lib/locales"
install -m 644 "$cef"/locales/* "$lib/locales/"
[[ -f $cef/CREDITS.html ]] && install -m 644 "$cef/CREDITS.html" "$stage/usr/share/doc/caliburn/CEF-CREDITS.html"

for required in libcef.so icudtl.dat resources.pak v8_context_snapshot.bin; do
    [[ -f $lib/$required ]] || { echo "error: CEF runtime file $required is missing from $cef" >&2; exit 1; }
done

if [[ $strip_cef == 1 ]]; then
    echo "==> stripping shared libraries"
    for so in "$lib"/*.so "$lib"/*.so.*; do
        [[ -f $so ]] && strip --strip-unneeded "$so"
    done
fi

# --- desktop integration ---------------------------------------------------------------------
install -m 644 "$root/assets/caliburn.desktop" "$stage/usr/share/applications/caliburn.desktop"
for size in 32 48 64 128 256 512; do
    install -Dm 644 "$root/assets/icons/caliburn-${size}x${size}.png" "$stage/usr/share/icons/hicolor/${size}x${size}/apps/caliburn.png"
done
install -Dm 644 "$root/assets/icons/caliburn.svg" "$stage/usr/share/icons/hicolor/scalable/apps/caliburn.svg"

# Lets Polkit ask for the user's password before saved passwords are shown (src/system/polkit.rs).
install -Dm 644 "$root/packaging/io.github.falaaaaaaafel.caliburn.policy" "$stage/usr/share/polkit-1/actions/io.github.falaaaaaaafel.caliburn.policy"

install -m 644 "$root/LICENSE" "$stage/usr/share/licenses/caliburn/LICENSE"
install -m 644 "$root/README.md" "$stage/usr/share/doc/caliburn/README.md"

du -sh "$stage" | sed 's/^/==> staged: /'
