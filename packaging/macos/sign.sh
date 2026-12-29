#!/usr/bin/env bash
# The release builder has already compiled and assembled dist/Toa.app.
set -euo pipefail
umask 077
app=dist/Toa.app
dmg="dist/Toa-$1-arm64.dmg"
[[ $(lipo -archs "$app/Contents/MacOS/toa") == arm64 ]]

work=$(mktemp -d)
keychain="$work/signing.keychain-db"
# codesign resolves the certificate through the user keychain search list.
original_keychains=()
while IFS= read -r path; do
    [[ -n "$path" ]] && original_keychains+=("$path")
done < <(security list-keychains -d user | sed -E 's/^[[:space:]]*"([^"]*)"$/\1/')
cleanup() {
    if (( ${#original_keychains[@]} )); then
        security list-keychains -d user -s "${original_keychains[@]}" || true
    fi
    security delete-keychain "$keychain" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT

password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
printf '%s' "$DEVELOPER_ID_CERTIFICATE_P12" | /usr/bin/base64 -D > "$work/certificate.p12"
security import "$work/certificate.p12" -k "$keychain" \
    -P "$DEVELOPER_ID_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
unset DEVELOPER_ID_CERTIFICATE_P12 DEVELOPER_ID_CERTIFICATE_PASSWORD
rm "$work/certificate.p12"
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain"
identity=$(security find-identity -v -p codesigning |
    awk -v team="($APPLE_TEAM_ID)" '/Developer ID Application:/ && index($0, team) { print $2 }')
if [[ ! $identity =~ ^[0-9A-Fa-f]{40}$ ]]; then
    echo "Expected one valid Developer ID Application certificate for this team." >&2
    exit 1
fi

codesign --force --sign "$identity" --timestamp --options runtime "$app"
codesign --verify --strict "$app"
sh packaging/package.sh dmg
codesign --sign "$identity" --timestamp "$dmg"
codesign --verify --strict "$dmg"

# Apple notarizes the contents of the outermost signed container in one submission.
if ! xcrun notarytool submit "$dmg" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
    --password "$APP_PASSWORD" --wait --timeout 20m --output-format json > "$work/result.json" ||
    [[ $(plutil -extract status raw "$work/result.json") != Accepted ]]; then
    cat "$work/result.json" >&2
    exit 1
fi
xcrun stapler staple "$dmg"
xcrun stapler validate "$dmg"
