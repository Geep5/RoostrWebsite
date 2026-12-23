# syntax=docker/dockerfile:1
# roostr.space - static files only: the app (app/, Rust on NSH) compiled to wasm, a serverless
# browser replica or a client of the visitor's own computer, and the website's plain pages
# (static/site). This image builds them and serves the result.
FROM rust:1-bookworm AS build
RUN rustup target add wasm32-unknown-unknown
# clang for the C in the crates, the sound headers because nsh builds the crate for this machine
# first, brotli for the compressed copies Caddy serves.
RUN apt-get update && apt-get install -y --no-install-recommends clang lld llvm brotli pkg-config libasound2-dev && rm -rf /var/lib/apt/lists/*
RUN cargo install --locked nsh-cli --version 0.10.1
WORKDIR /src
# The app embeds nothing from static/; its pages, fonts and engine are copied beside it.
# gpui/ holds the crates it shares and the fonts.
COPY static ./static
COPY gpui ./gpui
COPY app ./app
# Crates and compiled dependencies persist between builds of this builder. build-web.sh checks
# engine.wasm against engine-core.json first; nsh has compressed its own files already.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/usr/local/cargo/git \
	--mount=type=cache,target=/src/app/target \
	app/scripts/build-web.sh \
	&& find app/web-dist -type f \( -name '*.wasm' -o -name '*.js' -o -name '*.css' -o -name '*.html' -o -name '*.json' -o -name '*.ttf' \) \
		| while read -r f; do [ -e "$f.gz" ] || gzip -9 -k "$f"; [ -e "$f.br" ] || brotli -q 11 "$f"; done

FROM caddy:2-alpine
COPY --from=build /src/app/web-dist /srv
COPY Caddyfile /etc/caddy/Caddyfile
