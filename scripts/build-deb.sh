#!/usr/bin/env bash
# Build caliburn_<version>_amd64.deb from a staged tree.
#
#   scripts/build-deb.sh <stage-dir> <version> <out-dir>
set -euo pipefail

[[ $# -eq 3 ]] || { echo "usage: $0 <stage-dir> <version> <out-dir>" >&2; exit 2; }
stage=$1 version=$2 out=$3
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

mkdir -p "$out"
work=$(mktemp -d "$out/.caliburn-deb.XXXXXX")
trap 'rm -rf "$work"' EXIT
pkg=$work/pkg
mkdir -p "$out"
cp -a "$stage" "$pkg"

# Debian keeps the licence as the package's copyright file.
install -d "$pkg/usr/share/doc/caliburn"
mv "$pkg/usr/share/licenses/caliburn/LICENSE" "$pkg/usr/share/doc/caliburn/copyright"
rm -rf "$pkg/usr/share/licenses"

# The /t64 names are Ubuntu 24.04 / Debian 13; the plain names cover everything older.
depends=(
    libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxrandr2
    libgbm1 libdrm2 libnss3 libnspr4
    libnss3-tools
    "libasound2t64 | libasound2"
    libwayland-client0
    xdg-desktop-portal
    "libglib2.0-0t64 | libglib2.0-0"
    "libatk1.0-0t64 | libatk1.0-0"
    "libatk-bridge2.0-0t64 | libatk-bridge2.0-0"
    "libatspi2.0-0t64 | libatspi2.0-0"
    "libcups2t64 | libcups2"
    libdbus-1-3 libexpat1 libxkbcommon0 libcairo2 libpango-1.0-0 libudev1 libfontconfig1
)
joined=$(printf '%s, ' "${depends[@]}")
size_kb=$(du -sk "$pkg" | cut -f1)

install -d "$pkg/DEBIAN"
cat >"$pkg/DEBIAN/control" <<CONTROL
Package: caliburn
Version: $version
Section: web
Priority: optional
Architecture: amd64
Installed-Size: $size_kb
Maintainer: Caliburn contributors <noreply@github.com>
Depends: ${joined%, }
Recommends: xdg-desktop-portal-gtk | xdg-desktop-portal-kde | xdg-desktop-portal-gnome, polkitd | policykit-1
Homepage: https://github.com/falaaaaaaafel/caliburn
Description: Web browser for Linux that puts safety first
 Caliburn is a fast, private web browser with a Slint interface over an
 offscreen-rendered Chromium (CEF). It has per-profile data with custom
 avatars, a one-click importer for Firefox, Chrome and Brave, encrypted
 backups, Chrome Web Store extension support, a built-in ad, tracker and
 cookie-banner shield, and MPRIS media controls.
 .
 The Chromium runtime is bundled in /usr/lib/caliburn.
CONTROL

# Ubuntu 24.04 and later let only programs with an AppArmor profile use the user namespaces that
# Chromium's sandbox is made of. Caliburn does not start without the sandbox.
install -Dm644 "$root/packaging/caliburn.apparmor" "$pkg/etc/apparmor.d/caliburn"
echo /etc/apparmor.d/caliburn >"$pkg/DEBIAN/conffiles"
cat >"$pkg/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
# Older AppArmor versions do not know the profile's syntax, and do not need it either.
if [ "$1" = configure ] && command -v apparmor_parser >/dev/null && [ -e /sys/kernel/security/apparmor/profiles ]; then
    apparmor_parser --replace --write-cache --skip-cache /etc/apparmor.d/caliburn 2>/dev/null || true
fi
POSTINST
cat >"$pkg/DEBIAN/postrm" <<'POSTRM'
#!/bin/sh
set -e
if [ "$1" = remove ] || [ "$1" = purge ]; then
    if command -v apparmor_parser >/dev/null && [ -e /sys/kernel/security/apparmor/profiles ]; then
        printf 'profile caliburn {}\n' | apparmor_parser --remove 2>/dev/null || true
    fi
fi
POSTRM
chmod 755 "$pkg/DEBIAN/postinst" "$pkg/DEBIAN/postrm"

# Normalise modes: directories 755, regular files 644 unless already executable.
find "$pkg" -type d -exec chmod 755 {} +
find "$pkg" -type f ! -perm -u+x -exec chmod 644 {} +

file=$out/caliburn_${version}_amd64.deb
TMPDIR=$work dpkg-deb --root-owner-group -Zxz -z6 --build "$pkg" "$file"
echo "==> $file"
