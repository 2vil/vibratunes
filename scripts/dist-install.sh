#!/usr/bin/env bash
# Build Vibratunes (native GPUI app) in release mode and install it on this machine.
#
#   Arch/Manjaro    cargo build --release (engine helper + native app)
#                   → makepkg → vibratunes-<version>-1-x86_64.pkg.tar.zst → pacman -U
#
#   scripts/dist-install.sh            # build + install + launch
#   scripts/dist-install.sh --no-run   # build + install, don't start the app
#
# Unlike the old Tauri build, the native app needs no Node/pnpm: its UI is Rust/GPUI.
set -euo pipefail

cd "$(dirname "$0")/.."
RUN_APP=1

for arg in "$@"; do
  case "$arg" in
    --no-run) RUN_APP=0 ;;
    -h|--help)
      sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) echo "unknown argument: $arg (supported: --no-run, --help)" >&2; exit 2 ;;
  esac
done

say()  { printf '\033[1;34m▸\033[0m %s\n' "$*"; }
ok()   { printf '\033[1;32m✓\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31m✗\033[0m %s\n' "$*" >&2; exit 1; }

export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null 2>&1 || fail "cargo not found - install rustup: https://rustup.rs"
command -v makepkg >/dev/null 2>&1 || fail "makepkg not found (pacman/base-devel is required on Arch)"

# Keep the user's 2-core build budget by default; override with VIBRATUNES_BUILD_JOBS=0
# (0 = let cargo use every core) or VIBRATUNES_BUILD_JOBS=N.
JOBS="${VIBRATUNES_BUILD_JOBS:-2}"
if [ "$JOBS" = "0" ]; then
  unset CARGO_BUILD_JOBS || true
else
  export CARGO_BUILD_JOBS="$JOBS"
fi
CARGO_PREFIX=()
if [ "$JOBS" != "0" ] && command -v taskset >/dev/null 2>&1 && [ "${VIBRATUNES_BUILD_NO_TASKSET:-0}" != "1" ]; then
  CARGO_PREFIX=(taskset -c 0,1)
fi
run_cargo() { "${CARGO_PREFIX[@]}" cargo "$@"; }

VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' native/Cargo.toml | head -1)"
[ -n "$VERSION" ] || fail "could not read the version from native/Cargo.toml"

sudo_maybe() {
  if sudo -n true 2>/dev/null; then
    sudo "$@"
  elif [ -t 0 ]; then
    sudo "$@"
  else
    say "sudo needs a password - run this to finish the install:"
    printf '    sudo %s\n' "$*"
    return 42
  fi
}

OS="$(uname -s)"
[ "$OS" = "Linux" ] || fail "this installer script targets Linux/Arch (detected $OS)"
command -v pacman >/dev/null 2>&1 || fail "pacman not found - this script builds the Arch package"

say "Building the sign-in helper (release)…"
run_cargo build --release -p limusic-login

say "Building Vibratunes native (release)…"
(cd native && run_cargo build --release)

BIN_NATIVE="target/release/limusic-native"
BIN_LOGIN="target/release/limusic-login"
[ -f "$BIN_NATIVE" ] || fail "release binary not found: $BIN_NATIVE"
[ -f "$BIN_LOGIN" ] || fail "release binary not found: $BIN_LOGIN"

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64) ARCH_PKG=x86_64 ;;
  aarch64) ARCH_PKG=aarch64 ;;
  *) fail "unsupported architecture: $ARCH" ;;
esac

say "Building the pacman package (pkg.tar.zst)…"
PKGROOT="target/packaging/vibratunes-native"
rm -rf "$PKGROOT"
mkdir -p "$PKGROOT/usr/lib/limusic-native" "$PKGROOT/usr/bin" \
         "$PKGROOT/usr/share/applications" "$PKGROOT/usr/share/licenses/vibratunes"
for size in 32x32 64x64 128x128 256x256; do
  mkdir -p "$PKGROOT/usr/share/icons/hicolor/$size/apps"
done

install -Dm755 "$BIN_NATIVE" "$PKGROOT/usr/lib/limusic-native/limusic-native"
install -Dm755 "$BIN_LOGIN" "$PKGROOT/usr/lib/limusic-native/limusic-login"
ln -s ../lib/limusic-native/limusic-native "$PKGROOT/usr/bin/limusic-native"
ln -s limusic-native "$PKGROOT/usr/bin/vibratunes"

install -Dm644 native/packaging/linux/limusic-native.desktop "$PKGROOT/usr/share/applications/vibratunes.desktop"
sed -e 's/^StartupWMClass=.*/NoDisplay=true/' -e '/^MimeType=/d' \
  native/packaging/linux/limusic-native.desktop \
  > "$PKGROOT/usr/share/applications/limusic-native.desktop"

ICONS="assets/icons"
for icon in 32:32x32 64:64x64 128:128x128 256:128x128@2x; do
  dir="$PKGROOT/usr/share/icons/hicolor/${icon%%:*}x${icon%%:*}/apps"
  install -Dm644 "$ICONS/${icon#*:}.png" "$dir/limusic-native.png"
  install -Dm644 "$ICONS/${icon#*:}.png" "$dir/vibratunes.png"
done
install -Dm644 LICENSE "$PKGROOT/usr/share/licenses/vibratunes/LICENSE"

PKGVER="${VERSION//-/_}"
cat > "$PKGROOT/PKGBUILD" <<EOF
pkgname=vibratunes
pkgver=${PKGVER}
pkgrel=1
pkgdesc="Vibratunes - desktop YouTube Music client"
arch=('${ARCH_PKG}')
license=('GPL-3.0-or-later')
depends=('mpv' 'webkit2gtk-4.1' 'gtk3' 'libxkbcommon' 'wayland' 'fontconfig' 'freetype2' 'openssl')
provides=('limusic-native')
conflicts=('limusic' 'limusic-native')
replaces=('limusic' 'limusic-native')
options=(!debug)
package() { cp -a "\$startdir/usr" "\$pkgdir"/; }
EOF

(cd "$PKGROOT" && makepkg -f >/dev/null)
PKG="$(ls "$PKGROOT"/vibratunes-${PKGVER}-1-${ARCH_PKG}.pkg.tar.zst 2>/dev/null | head -1 || true)"
[ -n "$PKG" ] || fail "makepkg produced no package under $PKGROOT"

say "Installing $(basename "$PKG")…"
if sudo_maybe pacman -U --noconfirm "$PKG"; then
  ok "Installed - launch with 'vibratunes' or from your app launcher."
else
  rc=$?
  [ "$rc" -eq 42 ] && RUN_APP=0 || exit "$rc"
fi

if [ "$RUN_APP" = "1" ]; then
  # Two copies never run at once on one profile; stop an old classic/native process first.
  if pgrep -x vibratunes >/dev/null 2>&1 || pgrep -x limusic-native >/dev/null 2>&1; then
    say "Stopping running Vibratunes…"
    pkill -x vibratunes 2>/dev/null || true
    pkill -x limusic-native 2>/dev/null || true
    sleep 1
  fi
  say "Launching…"
  nohup vibratunes >/dev/null 2>&1 &
fi

ok "Done."
