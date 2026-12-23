#!/usr/bin/env bash
set -euo pipefail

# get-dbmaster.sh - download the latest DBMaster release and install it.
#
# Linux: fetches the newest release tarball from GitHub, extracts it, and
# hands off to the bundled install.sh (which installs the binary, icon,
# desktop entry, man page, and licences). An optional first argument is the
# install prefix and is passed straight through to install.sh:
#
#   curl -fsSL .../get-dbmaster.sh | sudo bash            # system-wide (/usr/local)
#   curl -fsSL .../get-dbmaster.sh | bash -s -- ~/.local  # user-local (no sudo)
#
# macOS (Apple Silicon): puts DBMaster.app into ~/Applications, or the folder
# given as the first argument, and links the command line tool into
# ~/.local/bin. No sudo. A file curl downloads carries no quarantine
# attribute, so Gatekeeper does not stop the first launch:
#
#   curl -fsSL .../get-dbmaster.sh | bash
#   curl -fsSL .../get-dbmaster.sh | bash -s -- /Applications  # admin accounts
#
# Both verify the download against the release's SHA256SUMS.

REPO="Supersynergy/DBMaster"
SOURCE_HELP="https://github.com/${REPO}#build-from-source"

fetch() { # fetch URL [OUTFILE]
	if command -v curl &>/dev/null; then
		if [[ $# -eq 2 ]]; then curl -fL --progress-bar "$1" -o "$2"; else curl -fsSL "$1"; fi
	elif command -v wget &>/dev/null; then
		if [[ $# -eq 2 ]]; then wget -q "$1" -O "$2"; else wget -qO- "$1"; fi
	else
		echo "Error: curl or wget is required to download DBMaster."
		exit 1
	fi
}

case "$(uname -s)-$(uname -m)" in
Linux-x86_64) PLATFORM="linux-x86_64" ;;
Darwin-arm64) PLATFORM="macos-aarch64" ;;
Darwin-*)
	echo "Error: releases ship for Apple Silicon Macs only."
	echo "On an Intel Mac, build from source: $SOURCE_HELP"
	exit 1
	;;
*)
	echo "Error: no release build for $(uname -s) $(uname -m)."
	echo "Build from source: $SOURCE_HELP"
	exit 1
	;;
esac

# The release page, not api.github.com: the API answers 60 anonymous requests
# an hour per IP address, shared by everything on the network, and refuses the
# rest. releases/latest redirects to .../releases/tag/<version>.
latest_url() {
	if command -v curl &>/dev/null; then
		curl -fsSLI -o /dev/null -w '%{url_effective}' "$1"
	else
		wget -S --spider "$1" 2>&1 | sed -n 's/^ *[Ll]ocation: *\([^ ]*\).*/\1/p' | tail -n 1 | tr -d '\r'
	fi
}
LATEST_URL=$(latest_url "https://github.com/${REPO}/releases/latest" || true)
VERSION="${LATEST_URL##*/releases/tag/}"

if [[ -z "$VERSION" || "$VERSION" == "$LATEST_URL" ]]; then
	echo "Error: Could not determine the latest release version."
	echo "Check your internet connection or visit https://github.com/${REPO}/releases."
	exit 1
fi

# The tag reads dbmaster-v0.23.0, the archive dbmaster-0.23.0-<platform>.
NAME="dbmaster-${VERSION#dbmaster-v}-${PLATFORM}"
TARBALL="${NAME}.tar.gz"
BASE="https://github.com/${REPO}/releases/download/${VERSION}"
DOWNLOAD_TMP="$(mktemp -d)"
trap 'rm -rf "$DOWNLOAD_TMP"' EXIT

echo "Downloading DBMaster ${VERSION#dbmaster-v}..."
if ! fetch "$BASE/$TARBALL" "$DOWNLOAD_TMP/$TARBALL"; then
	echo "Error: could not download $TARBALL. The release may have no build for this system:"
	echo "https://github.com/${REPO}/releases/tag/${VERSION}"
	echo "To build from source: $SOURCE_HELP"
	exit 1
fi
fetch "$BASE/SHA256SUMS" "$DOWNLOAD_TMP/SHA256SUMS"

echo "Verifying..."
EXPECTED=$(grep " \*\?${TARBALL}\$" "$DOWNLOAD_TMP/SHA256SUMS" | cut -d' ' -f1)
if command -v sha256sum &>/dev/null; then
	ACTUAL=$(sha256sum "$DOWNLOAD_TMP/$TARBALL" | cut -d' ' -f1)
else
	ACTUAL=$(shasum -a 256 "$DOWNLOAD_TMP/$TARBALL" | cut -d' ' -f1)
fi
if [[ -z "$EXPECTED" || "$EXPECTED" != "$ACTUAL" ]]; then
	echo "Error: the download does not match the release's SHA256SUMS. Nothing was installed."
	exit 1
fi

echo "Extracting..."
tar -xzf "$DOWNLOAD_TMP/$TARBALL" -C "$DOWNLOAD_TMP"
EXTRACT_DIR="$DOWNLOAD_TMP/$NAME"

if [[ "$PLATFORM" == linux-* ]]; then
	if [[ ! -f "$EXTRACT_DIR/install.sh" ]]; then
		echo "Error: install.sh not found in the downloaded release package."
		exit 1
	fi
	echo "Running the bundled installer..."
	chmod +x "$EXTRACT_DIR/install.sh"
	"$EXTRACT_DIR/install.sh" "$@"
	exit 0
fi

# An older signed release retains its original bundle name. Do not
# rewrite Info.plist or re-sign it, and never downgrade a DBMaster.app
# installation by putting an old DBviewy bundle at the new path.
APP=DBMaster.app
if [[ ! -e "$EXTRACT_DIR/$APP" && ! -L "$EXTRACT_DIR/$APP" ]]; then
	APP=DBviewy.app
fi
SOURCE="$EXTRACT_DIR/$APP"
EXEC=DBMaster
if [[ "$APP" == DBviewy.app ]]; then EXEC=octa; fi
if [[ ! -d "$SOURCE" || -L "$SOURCE" || ! -x "$SOURCE/Contents/MacOS/$EXEC" ]]; then
	echo "Error: no usable DBMaster or legacy DBviewy bundle in the release." >&2
	exit 1
fi

APPS="${1:-$HOME/Applications}"
mkdir -p -- "$APPS"
APPS=$(cd -- "$APPS" && pwd -P)
DEST="$APPS/$APP"
LOCK="$APPS/.dbmaster-install.lock"
if ! mkdir -- "$LOCK"; then
	echo "Error: another install holds $LOCK. Nothing was replaced." >&2
	exit 1
fi
STAGING=""
BACKUP=""
cleanup() {
	local status=$?
	if [[ $status -ne 0 && -n "$BACKUP" && -d "$BACKUP" ]]; then
		if [[ ! -e "$DEST" && ! -L "$DEST" ]]; then
			/bin/mv -h -- "$BACKUP" "$DEST" || true
		fi
		if [[ -d "$BACKUP" ]]; then
			echo "Previous application preserved at $BACKUP" >&2
		fi
	fi
	rm -rf -- "$DOWNLOAD_TMP"
	if [[ -n "$STAGING" ]]; then
		# Only discard this run's unpublished candidate. An old bundle
		# stored alongside it is the rollback copy and stays in place.
		rm -rf -- "$STAGING/candidate.app"
		rmdir -- "$STAGING" 2>/dev/null || true
	fi
	rmdir -- "$LOCK" || true
	exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

bundle_id() {
	plutil -extract CFBundleIdentifier raw -o - "$1/Contents/Info.plist" 2>/dev/null
}
FORK_BUNDLE_ID=dev.octa.Octa

if [[ -L "$DEST" || ( -e "$DEST" && ! -d "$DEST" ) ]]; then
	echo "Error: refusing to overwrite $DEST. Nothing was replaced." >&2
	exit 1
fi
if [[ -d "$DEST" && "$(bundle_id "$DEST")" != "$FORK_BUNDLE_ID" ]]; then
	echo "Error: $DEST is a different application. Nothing was replaced." >&2
	exit 1
fi
STAGING=$(mktemp -d "$APPS/.dbmaster-install.XXXXXXXX")
CANDIDATE="$STAGING/candidate.app"
BACKUP="$STAGING/$APP.previous"
# Stage on the destination volume, where the final move is a rename.
# Verify before moving an existing bundle out of the way.
ditto "$SOURCE" "$CANDIDATE"
codesign --verify --deep --strict -- "$CANDIDATE"
if [[ "$(bundle_id "$CANDIDATE")" != "$FORK_BUNDLE_ID" ]]; then
	echo "Error: the signed app has an unexpected bundle identifier." >&2
	exit 1
fi
if [[ -d "$DEST" ]]; then
	mv -h -- "$DEST" "$BACKUP"
fi
if ! mv -h -- "$CANDIDATE" "$DEST"; then
	echo "Error: could not move the staged application into place." >&2
	exit 1
fi
echo "Installed $DEST"
if [[ -d "$BACKUP" ]]; then
	echo "Previous application kept at $BACKUP"
fi
if [[ "$APP" == DBMaster.app && -d "$APPS/DBviewy.app" ]]; then
	echo "Your earlier DBviewy.app was left untouched at $APPS/DBviewy.app"
fi

BIN="$HOME/.local/bin"
mkdir -p -- "$BIN"
LINK="$BIN/dbmaster"
# A current/legacy symlink in this destination is ours. Leave a standalone
# CLI (or a link to a different installation) exactly where it was.
PREVIOUS_LINK=""
if [[ -L "$LINK" ]]; then
	PREVIOUS_LINK=$(readlink "$LINK")
	if [[ "$PREVIOUS_LINK" != /* ]]; then
		PREVIOUS_LINK="$BIN/$PREVIOUS_LINK"
	fi
	# Compare the containing folder physically: /var and /private/var
	# can be the same managed installation. Do not follow bundle links.
	case "$PREVIOUS_LINK" in
	*/DBMaster.app/Contents/MacOS/DBMaster|*/DBMaster.app/Contents/MacOS/octa|*/DBviewy.app/Contents/MacOS/octa)
		bundle_path="${PREVIOUS_LINK%/Contents/MacOS/*}"
		if link_apps=$(cd -- "${bundle_path%/*}" 2>/dev/null && pwd -P); then
			PREVIOUS_LINK="$link_apps/${bundle_path##*/}/Contents/MacOS/$EXEC"
		fi
		;;
	esac
fi
if [[ "$PREVIOUS_LINK" == "$APPS/$APP/Contents/MacOS/$EXEC" ||
      ( "$APP" == DBMaster.app && "$PREVIOUS_LINK" == "$APPS/DBviewy.app/Contents/MacOS/$EXEC" ) ||
      ( ! -e "$LINK" && ! -L "$LINK" ) ]]; then
	ln -sfn -- "$DEST/Contents/MacOS/$EXEC" "$LINK"
	echo "Linked the command line tool to $LINK"
else
	echo "Existing CLI left unchanged: $LINK"
	echo "Use $DEST/Contents/MacOS/$EXEC for this copy."
fi
case ":$PATH:" in
*":$BIN:"*) ;;
*) echo "Add it to your PATH: echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.zprofile" ;;
esac
