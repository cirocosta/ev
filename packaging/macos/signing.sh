#!/bin/bash
# reuse one local identity; never create keys or trust material during installs.
set -euo pipefail

name='ev Local Code Signing'
root=$(cd "$(dirname "$0")/../.." && pwd)
keychain="$HOME/Library/Keychains/login.keychain-db"
security=${SECURITY:-/usr/bin/security}

identity() {
    local identities
    identities=$("$security" find-identity -v -p codesigning) || return 3
    printf '%s\n' "$identities" | awk -v name="$1" '
        { label=$0; sub(/^[^"]*"/, "", label); sub(/"[^"]*$/, "", label) }
        $2 == name || label == name { hash=$2; count++ }
        END { if (count == 1) print hash; else exit (count == 0 ? 1 : 2) }'
}

adhoc() {
    echo 'warning: signing ad hoc; Accessibility and Microphone grants can be lost after a rebuild.' >&2
    echo 'warning: run make signing-setup once on this Mac to keep them across installs.' >&2
    printf '%s\n' '-'
}

if [[ ${1:-} == check || ${1:-} == resolve ]]; then
    # an explicit dash opts out; an empty install setting discovers the default.
    if [[ $1 == resolve && ${2:-} == - ]]; then
        adhoc
        exit 0
    fi
    if hash=$(identity "${2:-$name}"); then
        printf '%s\n' "$hash"
    else
        status=$?
        if [[ $1 == resolve && -z ${2:-} && $status == 1 ]]; then
            adhoc
        else
            echo "No unique valid signing identity: ${2:-$name} (lookup status $status)" >&2
            echo 'Run make signing-setup once, or supply SIGN_IDENTITY with an existing code-signing identity.' >&2
            exit 1
        fi
    fi
    exit 0
fi
if [[ ${1:-} != setup ]]; then
    echo "usage: $0 setup | check [identity] | resolve [identity]" >&2
    exit 1
fi

if hash=$(identity "$name"); then
    echo "Reusing $name."
else
    if "$security" find-certificate -c "$name" "$keychain" >/dev/null 2>&1 ||
        "$security" find-key -l "$name" "$keychain" >/dev/null 2>&1; then
        echo 'Existing ev signing material is unavailable or invalid. Inspect it in Keychain Access; do not regenerate the key.' >&2
        exit 1
    fi
    echo 'Creating a local ev signing identity in your login Keychain.'
    echo 'The certificate will be trusted for code signing only, in your user account.'
    echo 'macOS may ask you to authorize the Keychain and trust changes.'
    umask 077
    mkdir -p "$root/.agi.local"
    work=$(mktemp -d "$root/.agi.local/signing.XXXXXX")
    trap 'unset key password; rm -rf -- "$work"' EXIT
    key=$(/usr/bin/openssl genrsa 3072 2>/dev/null)
    printf '%s\n' "$key" | /usr/bin/openssl req -new -x509 -sha256 -days 3650 \
        -key /dev/stdin -subj "/CN=$name/" \
        -addext 'basicConstraints=critical,CA:FALSE' \
        -addext 'keyUsage=critical,digitalSignature' \
        -addext 'extendedKeyUsage=critical,codeSigning' \
        -out "$work/cert.pem"
    password=$(/usr/bin/openssl rand -hex 32)
    # Only the password-encrypted PKCS#12 touches disk, in a private directory.
    printf '%s\n' "$key" | /usr/bin/openssl pkcs12 -export \
        -inkey /dev/stdin -in "$work/cert.pem" -name "$name" -descert \
        -passout fd:3 -out "$work/identity.p12" 3<<<"$password"
    unset key
    "$security" import "$work/identity.p12" -k "$keychain" -f pkcs12 \
        -P "$password" -x -T /usr/bin/codesign
    unset password
    rm -f "$work/identity.p12"
    "$security" add-trusted-cert -r trustRoot -p codeSign -k "$keychain" "$work/cert.pem"
    "$security" verify-cert -c "$work/cert.pem" -p codeSign -L
    hash=$(identity "$name")
fi

# Pin the actual certificate, not just a name that could become ambiguous later.
printf '# local code-signing identity; keep the original Keychain key\nSIGN_IDENTITY := %s\n' "$hash" >"$root/.signing.local.mk"
echo 'Saved .signing.local.mk. Future make install runs will reuse this identity.'
echo 'Grant ev Accessibility and Microphone access once after switching signatures.'
