#!/usr/bin/env bash
# Signs "ElastOS Home.app" and makes the disk image that people download.
#
#   sign-mac.sh --check
#       Says which of the owner's three things are missing on this Mac.
#   sign-mac.sh --trial DIR VERSION
#       Everything except the owner's part: signs for this Mac only, makes the
#       image and checks both. A downloaded trial does not open on other Macs.
#   sign-mac.sh DIR VERSION
#       The real one: signs with the Developer ID, lets Apple check the app and
#       the image, attaches both answers and checks what a person's Mac checks.
#
# DIR holds the app that package.py made. The image is written beside it.
#
# The owner's three things, once:
#   1. A membership of the Apple Developer Program for Elacity Labs.
#   2. Its certificate "Developer ID Application" in this Mac's keychain
#      (Xcode, Settings, Accounts, Manage Certificates). The name goes into
#      ELASTOS_MAC_IDENTITY when there is more than one.
#   3. The way to Apple's check, stored in the keychain under one name:
#        xcrun notarytool store-credentials elastos-home
#      It asks for the Apple ID, the team and an app-specific password, or for
#      an App Store Connect key. No secret is given to this script.
set -euo pipefail

NAME="ElastOS Home"
ID=com.elacitylabs.elastos.home
PROFILE="${ELASTOS_MAC_NOTARY_PROFILE:-elastos-home}"

die() { echo "sign-mac: $*" >&2; exit 1; }
[[ "$(uname -s)" == Darwin ]] || die "this needs a Mac"

identities() {
    security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"$/\1/p' | sort -u
}

find_identity() {
    local all
    if [[ -n "${ELASTOS_MAC_IDENTITY:-}" ]]; then
        printf '%s\n' "$ELASTOS_MAC_IDENTITY"
        return 0
    fi
    all="$(identities)"
    [[ -n "$all" ]] || die "no certificate \"Developer ID Application\" in this keychain (run: $0 --check)"
    [[ "$(wc -l <<<"$all")" -eq 1 ]] || die "more than one certificate; name one in ELASTOS_MAC_IDENTITY"
    printf '%s\n' "$all"
}

check() {
    local missing=0
    for tool in codesign notarytool stapler; do
        xcrun --find "$tool" >/dev/null 2>&1 || { echo "missing: $tool (install Xcode)"; missing=1; }
    done
    if [[ -n "$(identities)" ]]; then
        echo "ready:   certificate $(identities | sed -n 1p)"
    else
        echo "missing: the certificate \"Developer ID Application\" (needs the Apple Developer Program)"
        missing=1
    fi
    if xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null 2>&1; then
        echo "ready:   Apple's check answers under the name $PROFILE"
    else
        echo "missing: the way to Apple's check. Run: xcrun notarytool store-credentials $PROFILE"
        missing=1
    fi
    return "$missing"
}

# Apple looks at every byte and answers in some minutes. Its reasons are shown.
let_apple_check() {
    local file="$1" answer id status
    answer="$(xcrun notarytool submit "$file" --keychain-profile "$PROFILE" --wait --output-format json)" \
        || die "Apple's check could not be asked: $answer"
    id="$(plutil -extract id raw -o - - <<<"$answer")"
    status="$(plutil -extract status raw -o - - <<<"$answer")"
    if [[ "$status" != Accepted ]]; then
        xcrun notarytool log "$id" --keychain-profile "$PROFILE" >&2 || true
        die "Apple did not accept $(basename "$file"): $status"
    fi
}

make_image() {
    local app="$1" image="$2" stage
    stage="$(mktemp -d)"
    chmod 755 "$stage"
    ditto "$app" "$stage/$NAME.app"
    # One thing to see and to open. Its first page puts it among the apps.
    hdiutil create -quiet -volname "$NAME" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$image"
    rm -rf "$stage"
}

[[ $# -gt 0 ]] || { sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
if [[ "$1" == --check ]]; then
    check
    exit
fi
TRIAL=false
if [[ "$1" == --trial ]]; then TRIAL=true; shift; fi
[[ $# -eq 2 ]] || die "expected a folder and a version"
APP="$1/$NAME.app"
IMAGE="$1/elastos-home-$2-mac.dmg"
[[ -d "$APP" ]] || die "no app there: $APP"
[[ "$(plutil -extract ElastOSVersion raw -o - "$APP/Contents/Info.plist")" == "$2" ]] \
    || die "the app is not version $2"
[[ "$(plutil -extract CFBundleIdentifier raw -o - "$APP/Contents/Info.plist")" == "$ID" ]] \
    || die "the app has another name inside"
[[ "$("$APP/Contents/MacOS/$NAME" --version)" == "elastos-home-icon $2" ]] \
    || die "the program inside says another version"

if [[ "$TRIAL" == true ]]; then
    IDENTITY=-
    STAMP=(--timestamp=none)
else
    IDENTITY="$(find_identity)"
    STAMP=(--timestamp)
fi
# The hardened runtime, and no exception from it: this program loads nothing
# from others. Home's own programs are not inside; they come with the release.
codesign --force --options runtime "${STAMP[@]}" --identifier "$ID" --sign "$IDENTITY" "$APP"
codesign --verify --strict --deep "$APP"
if [[ "$TRIAL" == false ]]; then
    ZIP="$(mktemp -d)/app.zip"
    ditto -c -k --keepParent "$APP" "$ZIP"
    let_apple_check "$ZIP"
    rm -rf "$(dirname "$ZIP")"
    xcrun stapler staple -q "$APP"
fi
make_image "$APP" "$IMAGE"
codesign --force "${STAMP[@]}" --sign "$IDENTITY" "$IMAGE"
hdiutil verify -quiet "$IMAGE"
if [[ "$TRIAL" == false ]]; then
    let_apple_check "$IMAGE"
    xcrun stapler staple -q "$IMAGE"
    # What a person's Mac asks when the download is opened.
    spctl --assess --type open --context context:primary-signature "$IMAGE" || die "a Mac would refuse the image"
    spctl --assess --type execute "$APP" || die "a Mac would refuse the app"
fi
echo "$IMAGE"
