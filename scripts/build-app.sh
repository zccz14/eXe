#!/bin/sh
# Builds eXe.app from clients/macos, optionally embedding the matching `exe`
# device binary so the desktop app works out of the box with zero CLI setup.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
PROFILE=${1:-release}
ARCH=${ARCH:-$(uname -m)}
VERSION=$(node -p "require('$ROOT/package.json').version")
APP="$ROOT/dist/eXe.app"
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
SIGN_KEYCHAIN="${CODESIGN_KEYCHAIN:-}"

sign_target() {
  target=$1
  ident=$2
  if [ -n "$SIGN_KEYCHAIN" ]; then
    codesign --force --sign "$SIGN_IDENTITY" --keychain "$SIGN_KEYCHAIN" --identifier "$ident" "$target" >/dev/null
  else
    codesign --force --sign "$SIGN_IDENTITY" --identifier "$ident" "$target" >/dev/null
  fi
}

cd "$ROOT/clients/macos"
swift build -c "$PROFILE" --arch "$ARCH"
BIN=$(swift build -c "$PROFILE" --arch "$ARCH" --show-bin-path)/ExeApp

rm -rf "$APP" "$ROOT/dist/exe.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/exe-app"

EXE_SOURCE="${EXE_BIN:-}"
if [ -z "$EXE_SOURCE" ]; then
  if [ -x "$ROOT/clients/target/release/exe" ]; then
    EXE_SOURCE="$ROOT/clients/target/release/exe"
  elif [ -x "$ROOT/clients/target/debug/exe" ]; then
    EXE_SOURCE="$ROOT/clients/target/debug/exe"
  fi
fi
if [ -n "$EXE_SOURCE" ] && [ -x "$EXE_SOURCE" ]; then
  cp "$EXE_SOURCE" "$APP/Contents/MacOS/exe"
  chmod 0755 "$APP/Contents/MacOS/exe"
  echo "embedded exe binary from $EXE_SOURCE"
fi

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>io.ntnl.exe</string>
  <key>CFBundleName</key><string>eXe</string>
  <key>CFBundleDisplayName</key><string>eXe</string>
  <key>CFBundleExecutable</key><string>exe-app</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSAppleEventsUsageDescription</key>
  <string>eXe 用它检查并执行跨 App 的自动化（例如通过 System Events 操作界面）。</string>
</dict>
</plist>
PLIST

if [ -x "$APP/Contents/MacOS/exe" ]; then
  sign_target "$APP/Contents/MacOS/exe" io.ntnl.exe.core
fi
sign_target "$APP" io.ntnl.exe
codesign --verify --deep --strict "$APP"

echo "built $APP ($VERSION, arch=$ARCH, sign=$SIGN_IDENTITY)"
