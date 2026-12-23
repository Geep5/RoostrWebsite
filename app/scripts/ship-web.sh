#!/usr/bin/env bash
# Build roostr.space and release it: what build-web.sh needs, plus `fly` signed in and `brotli`.
#
#   scripts/ship-web.sh               # build, then release
#   scripts/ship-web.sh --build-only  # build the site and its image, release nothing
set -euo pipefail

cd "$(dirname "$0")/.."
command -v brotli >/dev/null || { echo "Needs brotli: brew install brotli" >&2; exit 1; }
scripts/build-web.sh
# The compressed copies Caddy serves; nsh has made those of its own files.
find web-dist -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.css' -o -name '*.html' -o -name '*.json' -o -name '*.ttf' \) -print0 |
	while IFS= read -r -d '' f; do
		[[ -e $f.gz ]] || gzip -9 -k "$f"
		[[ -e $f.br ]] || brotli -q 11 "$f"
	done
cd ..
fly deploy --remote-only "$@"
