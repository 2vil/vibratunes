#!/usr/bin/env bash
# Vibratunes as a .deb and an .rpm (native/DECISIONS.md D129, D141), from the same two binaries as
# the AppImage. Neither bundles a library: each names what it loads, by package (dpkg-shlibdeps) or
# by soname (rpmbuild reads the ELF files), so the system's package manager brings libmpv 2, WebKitGTK
# 4.1 and a new enough glibc (2.39, the build host's). The binaries live in /usr/lib/limusic-native,
# where the app finds limusic-login beside itself, with /usr/bin/limusic-native linked to it. A
# package copy never updates itself (update.rs: no AppImage, nothing to swap); its banner opens the
# release page.
#
# The package is `vibratunes`, the classic app's name, so installing it upgrades that one in place,
# and it takes the place of the betas' `limusic-native`. What a user of the classic package may point at
# stays: `vibratunes.desktop` (a pinned launcher) and `/usr/bin/vibratunes` (their login entry).
#
#   native/packaging/linux/packages.sh <folder holding limusic-native and limusic-login> <out folder>
#
# Writes <out>/vibratunes-native-x86_64.deb and .rpm. Needs dpkg-dev and rpm, and the libraries the
# binaries load installed as packages: dpkg-shlibdeps asks dpkg which package holds each one.
set -euo pipefail
[ $# = 2 ] || { echo "usage: $0 <bin folder> <out folder>" >&2; exit 2; }
BIN="$(cd "$1" && pwd)"
mkdir -p "$2"
OUT="$(cd "$2" && pwd)"
HERE="$(cd "$(dirname "$0")" && pwd)"
ICONS="$HERE/../../../assets/icons"
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$HERE/../../Cargo.toml" | head -n 1)"
# semver's prerelease hyphen is a tilde in both formats, which sorts it before the release:
# 2.0.0~beta.9 < 2.0.0~beta.10 < 2.0.0. A hyphen would be a Debian revision and is refused by rpm.
PV="${VERSION/-/\~}"
SUMMARY="Desktop YouTube Music client"
ABOUT="Plays YouTube Music without a browser or ads, with your library, synced lyrics, karaoke and
listening together with friends."
HOMEPAGE="https://github.com/2vil/vibratunes"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
root="$work/root"
install -Dm755 "$BIN/limusic-native" "$root/usr/lib/limusic-native/limusic-native"
install -Dm755 "$BIN/limusic-login" "$root/usr/lib/limusic-native/limusic-login"
mkdir -p "$root/usr/bin"
ln -s ../lib/limusic-native/limusic-native "$root/usr/bin/limusic-native"
ln -s limusic-native "$root/usr/bin/vibratunes"
install -Dm644 "$HERE/limusic-native.desktop" "$root/usr/share/applications/vibratunes.desktop"
# The window's app id: KWin and the portals look for a file of that name. Hidden, and without the
# window class, so docks match the window to vibratunes.desktop, nor `vibratunes://`, which that one opens.
sed -e 's/^StartupWMClass=.*/NoDisplay=true/' -e '/^MimeType=/d' "$HERE/limusic-native.desktop" \
  > "$root/usr/share/applications/limusic-native.desktop"
for icon in 32:32x32 64:64x64 128:128x128 256:128x128@2x 512:icon; do
  dir="$root/usr/share/icons/hicolor/${icon%%:*}x${icon%%:*}/apps"
  install -Dm644 "$ICONS/${icon#*:}.png" "$dir/limusic-native.png"
  install -Dm644 "$ICONS/${icon#*:}.png" "$dir/vibratunes.png"
done

# Vulkan is opened at run time, so neither format finds it; without it wgpu falls back to GL (EGL,
# which WebKit brings), hence only recommended.

# .deb. dpkg-shlibdeps wants a debian/control to read, whatever it says.
mkdir -p "$work/debian" "$root/DEBIAN"
printf 'Source: vibratunes\n\nPackage: vibratunes\nArchitecture: amd64\n' > "$work/debian/control"
depends="$(cd "$work" && dpkg-shlibdeps -O \
  -eroot/usr/lib/limusic-native/limusic-native -eroot/usr/lib/limusic-native/limusic-login \
  | sed -n 's/^shlibs:Depends=//p')"
[ -n "$depends" ] || { echo "dpkg-shlibdeps found no dependencies" >&2; exit 1; }
cat > "$root/DEBIAN/control" <<EOF
Package: vibratunes
Version: $PV
Architecture: amd64
Maintainer: Vibratunes <$HOMEPAGE/issues>
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Depends: $depends
Recommends: libvulkan1
Provides: limusic-native
Conflicts: limusic, limusic-native
Replaces: limusic, limusic-native
Section: sound
Priority: optional
Homepage: $HOMEPAGE
Description: $SUMMARY
$(printf '%s\n' "$ABOUT" | sed 's/^/ /')
EOF
dpkg-deb --root-owner-group -Zxz --build "$root" "$OUT/vibratunes-native-x86_64.deb" >/dev/null
rm -r "$root/DEBIAN"

# .rpm. Requires come from the ELF files (libmpv.so.2()(64bit), libc.so.6(GLIBC_2.39)(64bit), ...).
# The binaries are already stripped: no debuginfo package, no build-id links, no brp scripts.
cat > "$work/vibratunes.spec" <<EOF
Name: vibratunes
Version: $PV
Release: 1
Summary: $SUMMARY
License: GPL-3.0-or-later
URL: $HOMEPAGE
Recommends: libvulkan.so.1()(64bit)
Provides: limusic-native = %{version}-%{release}
Obsoletes: limusic <= %{version}
Obsoletes: limusic-native <= %{version}
Conflicts: limusic
%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}
%global _binary_payload w19.zstdio

%description
$ABOUT

%install
cp -a "$root/." "%{buildroot}/"

%files
/usr/bin/limusic-native
/usr/bin/vibratunes
/usr/lib/limusic-native
/usr/share/applications/vibratunes.desktop
/usr/share/applications/limusic-native.desktop
/usr/share/icons/hicolor/*/apps/limusic-native.png
/usr/share/icons/hicolor/*/apps/vibratunes.png
EOF
rpmbuild --quiet -bb --target x86_64 --define "_topdir $work/rpm" "$work/vibratunes.spec"
mv "$work"/rpm/RPMS/x86_64/vibratunes-*.rpm "$OUT/vibratunes-native-x86_64.rpm"

# One entry in the app menu, not two.
grep -x NoDisplay=true "$root/usr/share/applications/limusic-native.desktop" >/dev/null \
  || { echo "limusic-native.desktop is not hidden" >&2; exit 1; }
# One program for a Listen Together invite's link: both the current and the old scheme open it.
[ "$(grep -lx 'MimeType=x-scheme-handler/vibratunes;x-scheme-handler/limusic;' "$root"/usr/share/applications/*.desktop)" = \
  "$root/usr/share/applications/vibratunes.desktop" ] \
  || { echo "vibratunes.desktop alone should open vibratunes:// and limusic://" >&2; exit 1; }
# What a user installs: each holds the app where the launcher points, and asks for libmpv.
dpkg-deb -c "$OUT/vibratunes-native-x86_64.deb" | grep -E ' \./usr/lib/limusic-native/limusic-native$' >/dev/null \
  || { echo "the .deb holds no usr/lib/limusic-native/limusic-native" >&2; exit 1; }
dpkg-deb -f "$OUT/vibratunes-native-x86_64.deb" Package | grep -x vibratunes >/dev/null \
  || { echo "the .deb is not the vibratunes package" >&2; exit 1; }
dpkg-deb -f "$OUT/vibratunes-native-x86_64.deb" Depends | grep libmpv2 >/dev/null \
  || { echo "the .deb does not depend on libmpv2" >&2; exit 1; }
rpm -qlp "$OUT/vibratunes-native-x86_64.rpm" | grep -x /usr/lib/limusic-native/limusic-native >/dev/null \
  || { echo "the .rpm holds no /usr/lib/limusic-native/limusic-native" >&2; exit 1; }
rpm -qRp "$OUT/vibratunes-native-x86_64.rpm" | grep -x "libmpv.so.2()(64bit)" >/dev/null \
  || { echo "the .rpm does not require libmpv.so.2" >&2; exit 1; }
ls -l "$OUT"/vibratunes-native-x86_64.{deb,rpm}
