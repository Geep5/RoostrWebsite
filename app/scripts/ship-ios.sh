#!/usr/bin/env bash
# Build the iPhone and iPad app and send it to App Store Connect (TestFlight).
#
#   scripts/ship-ios.sh <build>            # signed .ipa in target/ios/export
#   scripts/ship-ios.sh <build> --upload   # ...and upload it
#
# <build> must be higher than the last one uploaded. Xcode must be signed in to the developer
# account (Xcode > Settings > Accounts): the app is built unsigned and Xcode signs it on export
# with the App Store certificate it keeps in the cloud. Needs the `nsh` command 0.10.1, Rust's
# aarch64-apple-ios target, and Odin and glonOdin beside this repository (or GLON_ODIN_DIR).
set -euo pipefail

BUILD=${1:?"which build number?"}
VERSION=0.1.0
ID=app.roostr.Roostr
TEAM=${ROOSTR_TEAM_ID:-58GKGS43UM}
cd "$(dirname "$0")/../crates/roostr"
OUT=$PWD/../../target/ios
ARCHIVE=$OUT/Roostr.xcarchive
rm -rf "$OUT"
mkdir -p "$ARCHIVE/Products/Applications"

PATH="$HOME/.cargo/bin:$PATH" nsh package --target ios --id "$ID" --app-version "$VERSION" --build "$BUILD" --out "$OUT/app"
cp -R "$OUT/app/Roostr.app" "$ARCHIVE/Products/Applications/"

cat >"$ARCHIVE/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>ApplicationProperties</key><dict>
		<key>ApplicationPath</key><string>Applications/Roostr.app</string>
		<key>Architectures</key><array><string>arm64</string></array>
		<key>CFBundleIdentifier</key><string>$ID</string>
		<key>CFBundleShortVersionString</key><string>$VERSION</string>
		<key>CFBundleVersion</key><string>$BUILD</string>
		<key>SigningIdentity</key><string></string>
		<key>Team</key><string>$TEAM</string>
	</dict>
	<key>ArchiveVersion</key><integer>2</integer>
	<key>CreationDate</key><date>$(date -u +%Y-%m-%dT%H:%M:%SZ)</date>
	<key>Name</key><string>Roostr</string>
	<key>SchemeName</key><string>Roostr</string>
</dict></plist>
EOF
cat >"$OUT/ExportOptions.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>method</key><string>app-store-connect</string>
	<key>teamID</key><string>$TEAM</string>
	<key>signingStyle</key><string>automatic</string>
	<key>destination</key><string>$([[ "${2:-}" == "--upload" ]] && echo upload || echo export)</string>
</dict></plist>
EOF
xcodebuild -exportArchive -archivePath "$ARCHIVE" -exportPath "$OUT/export" \
	-exportOptionsPlist "$OUT/ExportOptions.plist" -allowProvisioningUpdates
