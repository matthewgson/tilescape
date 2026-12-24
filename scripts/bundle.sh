#!/usr/bin/env bash
# Build Tilescape.app into target/Tilescape.app.
#   scripts/bundle.sh            build the bundle
#   scripts/bundle.sh --install  ...and copy it to ~/Applications, with `tilescape` in ~/.local/bin
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
cargo build --release --locked --bins

app=target/Tilescape.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp target/release/tilescape "$app/Contents/MacOS/tilescape"
sed "s|<string>0\.1\.0</string>|<string>$version</string>|" config/Info.plist > "$app/Contents/Info.plist"

# macOS ties the Accessibility and Screen Recording permissions to the signature. With a
# certificate they survive rebuilds; ad hoc, every rebuild has to be allowed again. A self-signed
# one is enough. TILESCAPE_SIGN_IDENTITY picks another ("-" = ad hoc).
sign=-
for id in "${TILESCAPE_SIGN_IDENTITY:-}" "Tilescape Code Signing" "Glint Code Signing"; do
  [ "$id" = - ] && break
  if [ -n "$id" ] && security find-identity -p codesigning 2>/dev/null | grep -qF "\"$id\""; then sign=$id; break; fi
done
codesign --force --identifier app.tilescape.Tilescape --sign "$sign" "$app" 2>/dev/null
echo "Built $app ($(du -sh "$app" | cut -f1 | tr -d ' '), signed: $([ "$sign" = - ] && echo 'ad hoc' || echo "$sign"))"

if [ "${1:-}" = --install ]; then
  mkdir -p ~/Applications ~/.local/bin
  rm -rf ~/Applications/Tilescape.app
  cp -R "$app" ~/Applications/
  ln -sf ~/Applications/Tilescape.app/Contents/MacOS/tilescape ~/.local/bin/tilescape
  echo "Installed ~/Applications/Tilescape.app and ~/.local/bin/tilescape"
fi
