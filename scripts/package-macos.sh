#!/usr/bin/env bash
# Package the release build (Apple silicon) as Lenslet.app inside
# lenslet-<version>-macos.dmg in <dist>.
set -euo pipefail
version="$1"; dist="$2"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/Lenslet.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$dist"
bin="target/aarch64-apple-darwin/release/lenslet"
[ -f "$bin" ] || { echo "no macOS release build found" >&2; exit 1; }
install -m 755 "$bin" "$app/Contents/MacOS/lenslet"
iconset="$work/AppIcon.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  sips -z $size $size assets/app-icon.png --out "$iconset/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z $double $double assets/app-icon.png --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/AppIcon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Lenslet</string>
  <key>CFBundleDisplayName</key><string>Lenslet</string>
  <key>CFBundleIdentifier</key><string>dev.lenslet.Lenslet</string>
  <key>CFBundleExecutable</key><string>lenslet</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# The app's binary is the `lenslet` command too: this puts it on PATH. A
# script, not a link: started through a link, the app would not find its bundle.
cat > "$app/Contents/Resources/install-cli.sh" <<'CLI'
#!/bin/sh
# Install the `lenslet` command (`lenslet diagnosis`, `lenslet DIR`) into
# /usr/local/bin, or the folder given.
set -eu
app="$(cd "$(dirname "$0")/../.." && pwd -P)"
bin="${1:-/usr/local/bin}"
quoted_app="$(printf '%s' "$app" | sed "s/'/'\\\\''/g")"
tmp_dir="$(mktemp -d)"
chmod 700 "$tmp_dir"
new="$tmp_dir/lenslet"
trap 'rm -rf "$tmp_dir"' EXIT
printf "#!/bin/sh\nexec '%s/Contents/MacOS/lenslet' \"\$@\"\n" "$quoted_app" > "$new"
if mkdir -p -- "$bin" 2>/dev/null && [ -w "$bin" ]; then
  install -m 755 -- "$new" "$bin/lenslet"
elif [ -t 0 ]; then
  sudo sh -c 'mkdir -p -- "$1" && install -m 755 -- "$2" "$1/lenslet"' sh "$bin" "$new"
else
  # From a menu: macOS asks for the password.
  osascript - "$bin" "$new" <<'ASK'
on run {bin, new}
  do shell script "mkdir -p -- " & quoted form of bin & " && install -m 755 -- " & quoted form of new & " " & quoted form of (bin & "/lenslet") with administrator privileges
end run
ASK
fi
echo "Installed $bin/lenslet"
CLI
chmod 755 "$app/Contents/Resources/install-cli.sh"
codesign --force --deep --sign - "$app"
ln -s /Applications "$work/Applications"
rm -rf "$iconset"
hdiutil create -volname Lenslet -srcfolder "$work" -ov -format UDZO "$dist/lenslet-${version}-macos.dmg"
echo "$dist/lenslet-${version}-macos.dmg"
