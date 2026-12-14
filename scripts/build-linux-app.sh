#!/bin/sh
# Builds the native Linux GTK4 + libadwaita desktop client and optionally
# embeds the matching `exe` device binary beside it into dist/linux-<arch>.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
ARCH=${ARCH:-$(uname -m)}
OUT="$ROOT/dist/linux-$ARCH"

make -C "$ROOT/clients/linux" clean all

rm -rf "$OUT"
mkdir -p "$OUT"
cp "$ROOT/clients/linux/exe-app" "$OUT/exe-app"
chmod 0755 "$OUT/exe-app"
cp "$ROOT/clients/linux/io.ntnl.exe.desktop" "$OUT/io.ntnl.exe.desktop"

EXE_SOURCE="${EXE_BIN:-}"
if [ -z "$EXE_SOURCE" ]; then
  if [ -x "$ROOT/clients/target/release/exe" ]; then
    EXE_SOURCE="$ROOT/clients/target/release/exe"
  elif [ -x "$ROOT/clients/target/x86_64-unknown-linux-gnu/release/exe" ]; then
    EXE_SOURCE="$ROOT/clients/target/x86_64-unknown-linux-gnu/release/exe"
  fi
fi
if [ -n "$EXE_SOURCE" ] && [ -x "$EXE_SOURCE" ]; then
  cp "$EXE_SOURCE" "$OUT/exe"
  chmod 0755 "$OUT/exe"
  echo "embedded exe binary from $EXE_SOURCE"
fi

cat > "$OUT/install-desktop.sh" <<'INSTALL'
#!/bin/sh
set -eu
DIR=$(cd "$(dirname "$0")" && pwd)
BIN_DIR="$HOME/.local/bin"
APP_DIR="$HOME/.local/share/applications"
mkdir -p "$BIN_DIR" "$APP_DIR"
cp "$DIR/exe-app" "$BIN_DIR/exe-app"
chmod 0755 "$BIN_DIR/exe-app"
if [ -x "$DIR/exe" ]; then
  cp "$DIR/exe" "$BIN_DIR/exe"
  chmod 0755 "$BIN_DIR/exe"
fi
sed "s|^Exec=.*|Exec=$BIN_DIR/exe-app|" "$DIR/io.ntnl.exe.desktop" > "$APP_DIR/io.ntnl.exe.desktop"
echo "Installed eXe desktop client to $BIN_DIR/exe-app"
INSTALL
chmod 0755 "$OUT/install-desktop.sh"

echo "built Linux desktop app in $OUT"
