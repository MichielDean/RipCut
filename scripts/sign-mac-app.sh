#!/bin/bash
# RipCut mac app: bundle + stable self-signed code-signing identity +
# install to /Applications. Fully SSH-automatable; no GUI needed.
# TCC keys Accessibility on this signing identity, so ONE human grant in
# System Settings > Privacy & Security > Accessibility survives rebuilds.
set -u

KC_PASSWORD="ripcut-dev-keychain"
CERT_NAME="RipCut Dev"
KC="$HOME/Library/Keychains/ripcut-dev.keychain-db"
APP="/Applications/RipCut.app"
SRC_EXE="$HOME/ripcut/src-tauri/target/release/ripcut"

log() { printf '%s\n' "$*"; }

# 1. keychain
[ -f "$KC" ] || security create-keychain -p "$KC_PASSWORD" ripcut-dev.keychain
security unlock-keychain -p "$KC_PASSWORD" "$KC"
security set-keychain-settings -t 3600 -u ripcut-dev.keychain
# make it part of the default search path exactly once
security list-keychains -d user | grep -q ripcut-dev.keychain &&
  security list-keychains -d user \
    -s "$KC" $(security list-keychains -d user | grep -v ripcut-dev | tr -d '"' | tr '\n' ' ')

# 2. cert: create it fresh each run ONLY when absent (LibreSSL-safe:
# explicit OIDs, because this mac's LibreSSL 3.3 fails on the name "codeSigning")
if ! security find-certificate -c "$CERT_NAME" "$KC" >/dev/null 2>&1; then
  WORK=$(mktemp -d)
  cat > "$WORK/ext.cnf" <<'CNF'
[req]
distinguished_name = req_d
prompt = no
[req_d]
CN = RipCut Dev
O = RipCut
[ v3_req ]
extendedKeyUsage = 1.3.6.1.5.5.7.3.3, 1.3.6.1.5.5.7.3.1
keyUsage = digitalSignature, keyCertSign
basicConstraints = critical, CA:FALSE
CNF
  /usr/bin/openssl req -new -x509 -key "$WORK/k.pem" -out "$WORK/c.pem" \
    -days 3650 -config "$WORK/ext.cnf" -extensions v3_req
  /usr/bin/openssl pkcs12 -export -out "$WORK/c.p12" \
    -inkey "$WORK/k.pem" -in "$WORK/c.pem" -name "$CERT_NAME" \
    -passout pass:ripcut-p12
  security unlock-keychain -p "$KC_PASSWORD" "$KC"
  security import "$WORK/c.p12" -k "$KC" -P ripcut-p12 -T /usr/bin/codesign
  security set-key-partition-list -S apple-tool:,apple: \
    -k "$KC_PASSWORD" "$KC" > /dev/null 2>&1
  log "cert created inside keychain $KC"
  rm -rf "$WORK"
fi

# 3. bundle
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "$SRC_EXE" "$APP/Contents/MacOS/RipCut"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>RipCut</string>
  <key>CFBundleExecutable</key><string>RipCut</string>
  <key>CFBundleIdentifier</key><string>com.ripcut.desktop</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
</dict>
</plist>
PLIST

# 4. sign with the stable identity (trust settings are NOT required here;
# an unlocked keychain is enough, which keeps this fully non-interactive)
security unlock-keychain -p "$KC_PASSWORD" "$KC"
codesign --force --sign "$CERT_NAME" --keychain "$KC" "$APP" 2>&1 | head -2
codesign -dv "$APP" 2>&1 | grep -iE "Authority|Identifier" | head -2

# 5. launch through the GUI session (open, not a direct spawn)
open "$APP"
sleep 5
pgrep -x RipCut >/dev/null && log "RipCut running from $APP" || log "RipCut NOT running"
log "done — grant once in System Settings > Privacy & Security > Accessibility"
