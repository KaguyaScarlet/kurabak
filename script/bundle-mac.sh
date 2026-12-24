#!/bin/bash
# 產生 macOS 的 Kurabak.dmg（設計 2026-12-23-macos-app-bundle）與自動更新用的 Kurabak.app.zip
# （設計 2026-12-24-macos-self-update）。本機與 CI 共用。
#
# 用法：script/bundle-mac.sh [--debug]
#   --debug  產生 debug 建置，供本機測試更新流程
#
# KURABAK_SIGNING_PASSWORD     target/signing.p12 的密碼
# KURABAK_SIGNING_FINGERPRINT  選填，簽章憑證的 SHA-1（小寫）。有值時不自動產生憑證，且憑證必須相符
set -euo pipefail

# cargo-bundle 的 metadata 路徑相對於執行目錄。
cd "$(dirname "$0")/.."

BUNDLE_VERSION=0.12.0
P12=target/signing.p12
EXPECTED=${KURABAK_SIGNING_FINGERPRINT:-}

die() {
  echo "錯誤：$1" >&2
  # 顯示在 GitHub Actions 的執行摘要。
  [[ -z ${GITHUB_ACTIONS:-} ]] || echo "::error::$1"
  exit 1
}

PROFILE=release
PROFILE_ARGS=(--release)
if [[ $# -gt 0 ]]; then
  [[ $# -eq 1 && $1 == --debug ]] || die "不支援的參數：$*"
  [[ -z $EXPECTED ]] || die "--debug 不得用於正式憑證"
  PROFILE=debug
  PROFILE_ARGS=()
fi
OUT=target/$PROFILE/bundle/dmg
APP=$OUT/Kurabak.app
ZIP=$OUT/Kurabak.app.zip

if [[ -n $EXPECTED && -z ${KURABAK_SIGNING_PASSWORD:-} ]]; then
  die "缺少簽章憑證的密碼 KURABAK_SIGNING_PASSWORD"
fi
export KURABAK_SIGNING_PASSWORD=${KURABAK_SIGNING_PASSWORD:-development}

if [[ "$(cargo bundle --version 2>/dev/null)" != *"$BUNDLE_VERSION"* ]]; then
  die "需要 cargo-bundle ${BUNDLE_VERSION}，請執行：cargo install cargo-bundle --version $BUNDLE_VERSION --locked"
fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

if [[ ! -f $P12 ]]; then
  [[ -z $EXPECTED ]] || die "缺少簽章憑證 $P12"
  echo "產生本機開發用的簽章憑證 $P12"
  mkdir -p target
  cat > "$TMP/cert.cnf" <<'EOF'
[req]
distinguished_name = dn
x509_extensions = v3
prompt = no
[dn]
CN = Kurabak Development
[v3]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
EOF
  /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$TMP/cert.cnf" \
    -keyout "$TMP/key.pem" -out "$TMP/cert.pem" 2>/dev/null
  /usr/bin/openssl pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" \
    -out "$P12" -passout env:KURABAK_SIGNING_PASSWORD
fi

/usr/bin/openssl pkcs12 -in "$P12" -passin env:KURABAK_SIGNING_PASSWORD -nokeys -out /dev/null 2>/dev/null \
  || die "無法讀取簽章憑證 ${P12}，檔案損壞或密碼不符"

rm -rf "$OUT"
# cargo-bundle 0.12.0 建置時不傳 --package，在 workspace 只會建置根套件，所以先自行建置。
cargo build ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --package kurabak
cargo bundle ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --package kurabak --format dmg --binary-path "target/$PROFILE/kurabak"

# cargo-bundle 0.12.0 找不到 icon 或 info_plist_exts 的檔案時不報錯，直接略過。
[[ -f $APP/Contents/Resources/Kurabak.icns ]] || die "產出缺少圖示"
LOCALES=$(plutil -extract CFBundleLocalizations json -o - "$APP/Contents/Info.plist" 2>/dev/null || true)
[[ $LOCALES == '["zh-Hant"]' ]] || die "Info.plist 缺少 CFBundleLocalizations"
codesign --verify --strict "$APP" || die "簽章驗證失敗"

if [[ -n $EXPECTED ]]; then
  codesign -d --extract-certificates="$TMP/cert" "$APP" 2>/dev/null
  ACTUAL=$(shasum -a 1 "$TMP/cert0" | cut -d' ' -f1)
  [[ $ACTUAL == "$EXPECTED" ]] || die "簽章憑證的指紋不符：$ACTUAL"
fi

ditto -c -k --keepParent "$APP" "$ZIP"
ditto -x -k "$ZIP" "$TMP/unzipped"
codesign --verify --strict "$TMP/unzipped/Kurabak.app" || die "Kurabak.app.zip 解壓縮後簽章驗證失敗"

echo "$OUT/Kurabak.dmg"
echo "$ZIP"
