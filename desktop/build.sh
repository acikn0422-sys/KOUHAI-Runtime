#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
umask 077
export PYTHONDONTWRITEBYTECODE=1
out="$PWD/../target/mvp-002-b"
mkdir -p "$out/modules"
flags=(-parse-as-library -target "$(uname -m)-apple-macos15.0" -module-cache-path "$out/modules" -swift-version 5)
core=(Sources/Contract.swift Sources/Runtime.swift Sources/LocalRuntime.swift Sources/Storage.swift Sources/Conversation.swift)
case "${1:-build}" in
  test)
    xcrun swiftc "${flags[@]}" "${core[@]}" Tests/Checks.swift -o "$out/checks"
    exec "$out/checks" ;;
  client-test)
    xcrun swiftc "${flags[@]}" "${core[@]}" Tests/ClientChecks.swift -o "$out/client-checks"
    exec "$out/client-checks" ;;
  proof)
    name="KOUHAI Proof"
    id="dev.kouhai.desktop.mock.proof"
    flags+=(-D PROOF Tests/Proof.swift) ;;
  local-proof)
    name="KOUHAI Local Proof"
    id="dev.kouhai.desktop.local.proof"
    flags+=(-D LOCAL_PROOF Tests/LocalProof.swift) ;;
  build|run)
    name="KOUHAI Desktop"
    id="dev.kouhai.desktop.runtime" ;;
  *) echo "usage: ./build.sh [build|run|test|client-test|proof|local-proof]" >&2; exit 2 ;;
esac
app="$out/$name.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
xcrun swiftc "${flags[@]}" Sources/*.swift -o "$app/Contents/MacOS/KouhaiDesktop"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>KouhaiDesktop</string>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleDisplayName</key><string>$name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.1</string>
<key>LSMinimumSystemVersion</key><string>15.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>NSApplication</string>
<key>NSHumanReadableCopyright</key><string>KOUHAI · Development</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "$app"
if [[ "${1:-}" == run ]]; then open "$app"; fi
