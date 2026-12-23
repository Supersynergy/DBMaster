#!/usr/bin/env bash
set -euo pipefail

# Build a local Arch package from the current working tree for testing.
#
# Usage: ./pkg/build-local.sh [source|binary] [version]
#   source  — compiles from source during install (mirrors AUR experience)
#   binary  — pre-compiled, fast install
#   version defaults to 0.0.1
#
# Install: paru -U pkg/build/<type>/dbmaster-*.pkg.tar.zst
# Remove:  paru -R dbmaster  or  paru -R dbmaster-bin

TYPE="${1:-}"
VERSION="${2:-0.0.1}"

if [[ "$TYPE" != "source" && "$TYPE" != "binary" ]]; then
	echo "Usage: $0 <source|binary> [version]"
	echo ""
	echo "  source  — compiles from source during install (mirrors AUR)"
	echo "  binary  — pre-compiled binary, fast install"
	exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
BUILD_DIR="$SCRIPT_DIR/build/$TYPE"
ARCH="$(uname -m)"

rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR"

if [[ "$TYPE" == "source" ]]; then
	# -------------------------------------------------------------------
	# Source package — compiles during install
	# -------------------------------------------------------------------
	echo "==> Creating source tarball for version $VERSION..."
	tar czf "$BUILD_DIR/dbmaster-$VERSION.tar.gz" \
		--transform "s,^,dbmaster-$VERSION/," \
		--exclude='.git' \
		--exclude='target' \
		--exclude='pkg/build' \
		-C "$REPO_DIR" .

	cat >"$BUILD_DIR/PKGBUILD" <<'PKGBUILD_EOF'
# Local test build (source) — not for AUR
pkgname=dbmaster
pkgver=VERSION_PLACEHOLDER
pkgrel=1
pkgdesc="A modular multi-format data viewer and editor"
arch=('x86_64')
url="https://github.com/thorstenfoltz/octa"
license=('MIT')
depends=('gtk3' 'libxcb' 'libxkbcommon' 'openssl' 'fontconfig' 'freetype2' 'harfbuzz' 'fribidi')
makedepends=('rust' 'cargo' 'clang' 'cmake' 'nasm' 'pkgconf' 'asciidoctor')
conflicts=('dbmaster-bin')
options=(!lto)
source=("dbmaster-$pkgver.tar.gz")
sha256sums=('SKIP')

prepare() {
    cd "$pkgname-$pkgver"
    sed -i "s/^version = .*/version = \"$pkgver\"/" Cargo.toml
    export RUSTUP_TOOLCHAIN=stable
    cargo update --workspace
    cargo fetch --target "$(rustc -vV | sed -n 's/host: //p')"
}

build() {
    cd "$pkgname-$pkgver"
    export RUSTUP_TOOLCHAIN=stable
    export CARGO_TARGET_DIR=target
    export CARGO_BUILD_JOBS="$(nproc)"
    export MAKEFLAGS="-j$(nproc)"
    cargo build --frozen --release
    asciidoctor -b manpage docs/cli/dbmaster.1.adoc -o dbmaster.1
}

package() {
    cd "$pkgname-$pkgver"
    install -Dm755 "target/release/dbmaster" "$pkgdir/usr/bin/dbmaster"
    install -Dm644 "assets/dbmaster.svg" "$pkgdir/usr/share/icons/hicolor/scalable/apps/dbmaster.svg"
    install -Dm644 "pkg/linux/dbmaster.desktop" "$pkgdir/usr/share/applications/dbmaster.desktop"
    install -Dm644 "LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
    install -Dm644 "dbmaster.1" "$pkgdir/usr/share/man/man1/dbmaster.1"
}
PKGBUILD_EOF

	sed -i "s/VERSION_PLACEHOLDER/$VERSION/" "$BUILD_DIR/PKGBUILD"

	printf -v INSTALL_CMD 'cd %q && paru -Ui' "$BUILD_DIR"
	echo ""
	echo "Done! Source package prepared. Build and install with:"
	echo "$INSTALL_CMD"

else
	# -------------------------------------------------------------------
	# Binary package — pre-compiled, just installs files
	# -------------------------------------------------------------------
	echo "==> Building release binary..."
	cd "$REPO_DIR"
	# The build writes the version into Cargo.lock too. Both go back, also when
	# the build fails.
	reset_version() {
		sed -i 's/^version = .*/version = "0.0.0-dev"/' "$REPO_DIR/Cargo.toml"
		sed -i '/^name = "octa"$/{n;s/^version = .*/version = "0.0.0-dev"/}' "$REPO_DIR/Cargo.lock"
	}
	trap reset_version EXIT
	sed -i "s/^version = .*/version = \"$VERSION\"/" Cargo.toml
	cargo build --release 2>&1
	reset_version
	trap - EXIT

	cp "$REPO_DIR/target/release/dbmaster" "$BUILD_DIR/dbmaster"
	cp "$REPO_DIR/assets/dbmaster.svg" "$BUILD_DIR/dbmaster.svg"
	cp "$REPO_DIR/pkg/linux/dbmaster.desktop" "$BUILD_DIR/dbmaster.desktop"
	cp "$REPO_DIR/LICENSE" "$BUILD_DIR/LICENSE"
	# Render the man page from the asciidoc source so the local-test
	# binary package matches what the AUR dbmaster-bin / release tarball ship.
	if command -v asciidoctor &>/dev/null; then
		asciidoctor -b manpage "$REPO_DIR/docs/cli/dbmaster.1.adoc" -o "$BUILD_DIR/dbmaster.1"
	else
		echo "WARNING: asciidoctor not found; the local-test binary package won't include the man page."
		# Touch a placeholder so the PKGBUILD source list still resolves.
		: >"$BUILD_DIR/dbmaster.1"
	fi

	cat >"$BUILD_DIR/PKGBUILD" <<'PKGBUILD_EOF'
# Local test build (binary) — not for AUR
pkgname=dbmaster-bin
pkgver=VERSION_PLACEHOLDER
pkgrel=1
pkgdesc="A modular multi-format data viewer and editor (pre-compiled)"
arch=('x86_64')
url="https://github.com/thorstenfoltz/octa"
license=('MIT')
depends=('gtk3' 'libxcb' 'libxkbcommon' 'openssl' 'fontconfig' 'freetype2' 'harfbuzz' 'fribidi')
provides=('dbmaster')
conflicts=('dbmaster')
source=('dbmaster' 'dbmaster.svg' 'dbmaster.desktop' 'LICENSE' 'dbmaster.1')
sha256sums=('SKIP' 'SKIP' 'SKIP' 'SKIP' 'SKIP')

package() {
    install -Dm755 "$srcdir/dbmaster" "$pkgdir/usr/bin/dbmaster"
    install -Dm644 "$srcdir/dbmaster.svg" "$pkgdir/usr/share/icons/hicolor/scalable/apps/dbmaster.svg"
    install -Dm644 "$srcdir/dbmaster.desktop" "$pkgdir/usr/share/applications/dbmaster.desktop"
    install -Dm644 "$srcdir/LICENSE" "$pkgdir/usr/share/licenses/dbmaster/LICENSE"
    [[ -s "$srcdir/dbmaster.1" ]] && install -Dm644 "$srcdir/dbmaster.1" "$pkgdir/usr/share/man/man1/dbmaster.1"
}
PKGBUILD_EOF

	sed -i "s/VERSION_PLACEHOLDER/$VERSION/" "$BUILD_DIR/PKGBUILD"

	echo "==> Packaging binary..."
	cd "$BUILD_DIR"
	makepkg -sf

	PKG="$BUILD_DIR/dbmaster-bin-${VERSION}-1-${ARCH}.pkg.tar.zst"
	printf -v INSTALL_CMD 'paru -U %q' "$PKG"
	echo ""
	echo "Done! Install with:"
	echo "$INSTALL_CMD"
fi

PKGNAME="dbmaster"
[[ "$TYPE" == "binary" ]] && PKGNAME="dbmaster-bin"
echo ""
echo "Remove with:  paru -R $PKGNAME"

# Offer to run it straight away; paru still asks before it installs anything.
# Only on a terminal, so a scripted run never hangs on the question.
if [[ -t 0 ]]; then
	echo ""
	read -r -p "Run it now? [Y/n] " ANSWER || ANSWER=n
	if [[ ! "$ANSWER" =~ ^[Nn] ]]; then
		eval "$INSTALL_CMD"
	fi
fi
