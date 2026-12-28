# Roostr

Roostr's app and website. The app is one Rust codebase on
[NSH](https://crates.io/crates/nsh-core) (every `nsh` crate pinned to exactly
0.10.1) for the Mac, the iPhone and iPad, and, as WebAssembly, the workspace on
roostr.space (`/app`, `/app/object/<id>`, `/app/graph`, `/app/chat/<id>`, and
the join page `/j#r2.<blob>`). The site's other pages (`/`, `/guide`,
`/privacy`, `/office`) are plain HTML.

| Path | What |
|---|---|
| `app/crates/roostr` | The app: every screen, `src/boot/` for each platform, `nsh.json` for its name, icon, links and permissions |
| `app/crates/roostr-*` | What the screens stand on, without any drawing (below) |
| `app/scripts/` | Building and shipping: `bundle-mac.sh`, `ship-ios.sh`, `build-web.sh`, `ship-web.sh` |
| `static/` | The shared Odin engine for the browser (`engine.wasm` + `engine-core.json`), the website's pages (`site/`), images, fonts and spelling dictionaries |
| `app/crates/roostr/sounds/` | The app's sounds, recorded from [Ruido](https://ruido.ana.sh)'s "glass" cues (MIT, its `LICENSE` beside them) |
| `Dockerfile`, `Caddyfile`, `fly.toml` | roostr.space: Caddy on Fly, serving what `ship-web.sh` built |

## Two ways to run

- **With this computer's Roostr** (the Mac's default when it is there): the
  glonOdin store owns storage, signing and sync, and the app reads and writes
  through its API; its harness serves the computer features.
- **On its own** (the browser's default, the iPhone's only way): `roostr-replica`
  keeps the account on the device - the Odin engine replays, queries and plans,
  SQLite or IndexedDB keeps the records, Nostr relays carry them.

Both sync the same encrypted records, so one key's account is the same
everywhere.

## Crates

| Crate | What |
|---|---|
| `roostr-core` | The model: wire types, the `Backend` trait and its store and harness clients, the app `State`, navigation and tabs |
| `roostr-rt` | The async runtime `State` runs on |
| `roostr-engine` | The Odin engine: linked natively (its `build.rs` compiles the sibling `glonOdin`), `static/engine.wasm` in the browser |
| `roostr-replica`, `roostr-replica-store` | The account on this device, its sync and its storage |
| `roostr-nostr` | Keys, signing, encryption, space keys and the relay client |
| `roostr-direct` | An agent's live progress straight from the computer running it (WebRTC) |
| `roostr-page` | A page's text between Roostr's blocks and the editor |
| `roostr-doc`, `roostr-lint`, `roostr-spell` | Block edits and undo, checking a tool's code, spelling |
| `roostr-views`, `roostr-props`, `roostr-chat`, `roostr-files`, `roostr-finder`, `roostr-map`, `roostr-account`, `roostr-sheets` | The rules behind tables and boards, properties, chats, files, Finder, the graph, the account and exports |
| `roostr-phone` | The iPhone's Keychain, notifications and storage places |

## Build

Needs Rust (stable, through rustup), Odin and glonOdin as `../glonOdin` (or
`GLON_ODIN_DIR`), and `cargo install nsh-cli --version 0.10.1 --locked`.

```sh
app/scripts/bundle-mac.sh --install    # Roostr.app into ~/Applications
app/scripts/build-web.sh               # app/web-dist; also needs `brew install llvm`
app/scripts/ship-web.sh                # build and release roostr.space; needs fly and brotli
app/scripts/ship-ios.sh <build>        # signed iPhone app; --upload sends it to TestFlight
```

A Roostr service installed with `--web <this repo>` serves `app/web-dist` on
`http://127.0.0.1:5190/app` and builds it first when its sources are newer.

| Variable | Meaning |
|---|---|
| `ROOSTR_API`, `ROOSTR_API_TOKEN` | The store, `http://127.0.0.1:7333` and its token file unless set |
| `ROOSTR_HARNESS` | The harness, `http://127.0.0.1:7334` unless set |
| `ROOSTR_REPLICA_DIR` | Where the Mac keeps an account of its own |
| `ROOSTR_UI_STATE` | The file for this device's tabs, theme and panes |

## Check

```sh
cd app
cargo test --workspace                 # needs no store
cargo test -p roostr -- --include-ignored   # also the live_* tests: a store of their own, ROOSTR_TEST_STORE and ROOSTR_TEST_TOKEN, never 7333
```

`roostr-replica`'s sync tests start a relay: `ROOSTR_RELAY_BIN`, or
`../RoostrRelay` built with Odin.

## The shared engine

Encoding, replay, queries, mutation planning and the records merge are the same
Odin sources in the store and in every app. After changing them, make the
browser's copy again and commit both files:

```sh
node ../glonOdin/build-wasm.mjs .
```

`build-web.sh` and the tab itself refuse an `engine.wasm` that is not the one
`engine-core.json` names. Never edit the manifest by hand.

## Releasing the website

`ship-web.sh` builds here, because the build needs Odin and glonOdin, and puts
only `app/web-dist` in the image. `getroostr.fly.dev` and `www.roostr.space`
redirect to `roostr.space`, except the workspace and its files: a browser's
account lives in that address's storage.
