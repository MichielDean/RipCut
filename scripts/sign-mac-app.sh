#!/bin/bash
# RipCut mac app: bundle + self-signed code-signing certificate (stable TCC
# identity) + launch. Fully SSH-automatable; no GUI needed.
set -u
KEYCHAIN_NAME="ripcut-dev.keychain"
KEYCHAIN="$HOME/Library/Keychains/$KEYCHAIN_NAME"
KC_PASSWORD="ripcut-dev-keychain"
CERT_EMAIL="ripcut@local.dev"
CERT_NAME="RipCut Dev"
WORKDIR=$(mktemp -d)
APP="/Applications/RipCut.app"
SRC_EXE="$HOME/ripcut/src-tauri/target/release/ripcut"

log() { printf '%s\n' "$*"; }

# 1. keychain (script-controlled password, no GUI prompts)
if [ ! -f "$KEYCHAIN" ]; then
  security create-keychain -p "$KC_PASSWORD" "$KEYCHAIN_NAME" 2>/dev/null
fi
security unlock-keychain -p "$KC_PASSWORD" "$KEYCHAIN_NAME"
security set-keychain-settings -t 3600 -u "$KEYCHAIN_NAME"
log "keychain ready"
# make it a default search path so codesign finds it
security list-keychains | grep -q "$KEYCHAIN" &&
  security list-keychains -d user -s "$KEYCHAIN" \
    $(security list-keychains -d user | tr -d '"') || true
security unlock-keychain -p "$KC_PASSWORD" "$KEYCHAIN_NAME"

# 2. certificate (code signing, 10 years)
if ! security find-identity -v -p codesigning "$KEYCHAIN_NAME" 2>/dev/null | grep -q "valid identities found" && ! security find-identity -v -p codesigning "$KEYCHAIN_NAME" 2>/dev/null | grep -q " 1 valid identities found"; then
  cat > "$WORKDIR/openssl.cnf" << "CNF"
[req]
distinguished_name = dn
x509_extensions = v3_req
prompt = no
[dn]
CN = RipCut Dev
O = RipCut
[v3_req]
extendedKeyUsage = codeSigning, digitalSignature
keyUsage = digitalSignature, keyCertSign
basicConstraints = critical, CA:FALSE
CNF
  openssl genrsa -out "$WORKDIR/ripcut.key" 2048 2>/dev/null
  openssl req -new -x509 -key "$WORKDIR/ripcut.key" -out "$WORKDIR/ripcut.cer" \
    -days 3650 -config "$WORKDIR/openssl.cnf" -subj "/CN=$CERT_NAME/O=RipCut" \
    2>/dev/null
  openssl pkcs12 -export -out "$WORKDIR/ripcut.p12" \
    -inkey "$WORKDIR/ripcut.key" -in "$WORKDIR/ripcut.cer" \
    -name "$CERT_NAME" -passout pass:ripcut-p12 2>/dev/null
  security import "$WORKDIR/ripcut.p12" -k "$KEYCHAIN_NAME" \
    -P "ripcut-p12" -T /usr/bin/codesign
  # allow codesign to use the key without prompting
  security set-key-partition-list -S apple-tool:,apple: \
    -k "$KC_PASSWORD" "$KEYCHAIN_NAME" > /dev/null 2>&1
  # codeSigning EKU makes find-identity list it as codesigning-valid
  log "certificate created"
fi
security list-keychains -d user |
  grep -q "$KEYCHAIN" || {
    security list-keychains -d user -s "$KEYCHAIN" \
      "/Users/user/Library/Keychains/login.keychain-db"
  }
log "identities: $(security find-identity -v -p codesigning "$KEYCHAIN_NAME" 2>&1 | grep -c valid identities found)"


# 3. bundle
mkdir -p "$APP/Contents/MacOS" 2>/dev/null || {
  sudo mkdir -p "$APP/Contents/MacOS" 2>/dev/null || true
}
cp "$SRC_EXE" "$APP/Contents/MacOS/RipCut" || exit 1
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

# 4. sign with the stable identity
codesign --force --sign "$CERT_NAME" --keychain "$KEYCHAIN_NAME" "$APP" 2>&1 | head -2
codesign -dv "$APP" 2>&1 | grep -iE "Authority|Identifier" | head -4

# 5. launch (TCC prompt fires here if permission not yet granted)
open "$APP"
sleep 5
pgrep -x RipCut | head -1 >/dev/null && log "RipCut running" || log "RipCut NOT running"
log "done — if prompted on screen, click Allow / Open"
rm -rf "$WORKDIR"
