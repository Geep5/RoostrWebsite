#!/usr/bin/env bash
# Build roostr.space into app/web-dist, to be served at the site's root (Caddyfile): the app as
# 200.html, which answers every path of the workspace (/app/**), the join page with a title of
# its own, and the website's plain pages from static/site.
#
# Needs the `nsh` command 0.10.1, the wasm32-unknown-unknown target and LLVM, whose clang and
# llvm-ar build zstd for the browser (Apple's own can't): `brew install llvm`.
set -euo pipefail

cd "$(dirname "$0")/.."
APP=$PWD
STATIC=$APP/../static
OUT=$APP/web-dist
MADE=$APP/target/web

# The tab refuses an engine that is not the one its manifest names: a stale pair fails here.
WANT=$(sed -n 's/^  "sha256": "\(.*\)",\{0,1\}$/\1/p' "$STATIC/engine-core.json")
if [[ -z $WANT || $(shasum -a 256 "$STATIC/engine.wasm" | cut -d' ' -f1) != "$WANT" ]]; then
	echo "static/engine.wasm is not the one static/engine-core.json names. Make both again with glonOdin's build-wasm.mjs." >&2
	exit 1
fi

if ! command -v llvm-ar >/dev/null && [[ -x /opt/homebrew/opt/llvm/bin/llvm-ar ]]; then
	PATH="/opt/homebrew/opt/llvm/bin:$PATH"
fi
if ! command -v llvm-ar >/dev/null; then
	echo "Needs LLVM (llvm-ar) on the PATH: brew install llvm" >&2
	exit 1
fi

rm -rf "$MADE" "$OUT"
mkdir -p "$(dirname "$OUT")"
(cd crates/roostr && PATH="$HOME/.cargo/bin:$PATH" nsh package --target web --out "$MADE")
mv "$MADE/Roostr" "$OUT"

# One page of the app under another name, with a title, Roostr's icons, its own manifest (a
# saved app starts at /app) and a line for its head.
ICONS='<link rel="icon" type="image/png" href="/favicon.png"><link rel="apple-touch-icon" href="/logo.png">'
page() {
	TITLE=$2 HEAD=$ICONS$3 perl -pe 's{<title>.*?</title>}{<title>$ENV{TITLE}</title>$ENV{HEAD}}; s{/manifest\.webmanifest}{/manifest.json}' "$OUT/index.html" >"$OUT/$1"
}
page 200.html "Roostr" ""
page j.html "Join a space — Roostr" '<meta name="robots" content="noindex">'

# The website's own pages, the landing page in the place of the app's, whose packed copies
# would be served instead of it.
rm "$OUT"/index.html.* "$OUT/manifest.webmanifest"
cp "$STATIC"/site/*.html "$OUT/"
mkdir -p "$OUT/site"
cp -R "$STATIC"/site/{site.css,office.js,fonts} "$OUT/site/"
cp "$STATIC"/{engine.wasm,engine-core.json,favicon.png,logo.png,manifest.json,robots.txt,roostr-anim.webp,roostr-poster.webp} "$OUT/"
# What a kept page of the app before this one asks for.
cp scripts/start-over.js "$OUT/main.js"
cp scripts/start-over.js "$OUT/roostr_web.js"
# The fonts a person can pick (fonts.rs), and the landing page's own.
mkdir -p "$OUT/fonts"
cp "$APP/../gpui/crates/roostr-ui/fonts/"{IBMPlexSans,Intern,Geist,Allo,Satoshi,Sentient}*.ttf "$STATIC/fonts/"*.ttf "$OUT/fonts/"
echo "Built $OUT"
