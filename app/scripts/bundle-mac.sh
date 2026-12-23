#!/usr/bin/env bash
# Build the Mac app as Roostr.app, with its icon, signed for this Mac.
#
#   scripts/bundle-mac.sh               # into target/mac/Roostr.app
#   scripts/bundle-mac.sh <folder>      # into <folder>/Roostr.app
#   scripts/bundle-mac.sh --install     # and put it in ~/Applications, in place of the one there
#
# It has the name and the bundle id of the app it replaces, so the Dock, Spotlight and what
# macOS lets it use stay as they are. Needs the `nsh` command 0.10.1 and, for the app's own
# copy of the account, Odin and glonOdin beside this repository (or GLON_ODIN_DIR).
#
# The icon is crates/roostr/icons/mac.png: the logo on Apple's icon grid (824 of 1024 pixels).
set -euo pipefail

cd "$(dirname "$0")/../crates/roostr"
ID=space.roostr.desktop
INSTALL=
OUT=$PWD/../../target/mac
case "${1:-}" in
--install) INSTALL=1 ;;
"") ;;
*)
	mkdir -p "$1"
	OUT=$(cd "$1" && pwd)
	;;
esac

if [[ "$(nsh --version)" != "nsh 0.10.1"* ]]; then
	echo "Needs nsh 0.10.1: cargo install nsh-cli --version 0.10.1 --locked" >&2
	exit 1
fi

# rustup's cargo, which the build asks for its targets, before any other on the PATH.
PATH="$HOME/.cargo/bin:$PATH" nsh package --target macos --id "$ID" --sign - --out "$OUT"
APP=$OUT/Roostr.app
codesign --verify --deep --strict "$APP"
echo "Built $APP"

if [[ -n $INSTALL ]]; then
	if pgrep -qx Roostr || pgrep -qx roostr; then
		echo "Roostr is open: quit it, then run this again." >&2
		exit 1
	fi
	mkdir -p "$HOME/Applications"
	rm -rf "$HOME/Applications/Roostr.app"
	# Moved, not copied: one Roostr.app on the Mac, so Spotlight and the Dock open this one.
	mv "$APP" "$HOME/Applications/Roostr.app"
	echo "Installed $HOME/Applications/Roostr.app"
fi
