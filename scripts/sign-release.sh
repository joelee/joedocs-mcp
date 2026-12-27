#!/usr/bin/env bash
# Sign a release's checksums, once `just release` has published it
# (`just sign-release vX.Y.Z [--dry-run] [--replace] [--key PATH]`).
#
# Runs in the maintainer's terminal, with their release signing key: a hybrid
# ML-DSA-44 and Ed25519 SSH key, of which docs/release-signers has the public
# half (docs/release-signing.md says what it is for, and how to make one). It
#   1. checks the tag's signature, and that the release has its three archives
#      and SHA256SUMS;
#   2. downloads them, and checks every checksum, and every archive's GitHub
#      attestation against the tag's commit;
#   3. signs SHA256SUMS (ssh-keygen asks for the key's passphrase), and checks
#      the signature against docs/release-signers;
#   4. uploads SHA256SUMS.sig, downloads both files again and checks them.
# It stops at the first problem, naming the step and the reason. This script
# never reads the private key: it gives its path to ssh-keygen.
#
# --dry-run does 1 and 2, prints the rest and changes nothing; it needs no key.
# --replace replaces a signature that the release already has; without it, that
# is a problem. --key PATH is the private key (default
# ~/.ssh/joedocs-release), with its public half in PATH.pub.
#
# Needs: git, gh, shasum, and OpenSSH 10.6 or later to sign. Linux and macOS
# (no GNU-only flags).
#
# Test-only setting, for scripts/release-test.sh (`just release-test`); never
# set it for a real release:
#   JOEDOCS_RELEASE_TEST=1        skip the terminal check
set -euo pipefail

repo=joelee/joedocs-mcp
signers=docs/release-signers
namespace=joedocs-release
signer=joedocs
key_type=ssh-mldsa44-ed25519

usage() {
    echo "usage: just sign-release vX.Y.Z [--dry-run] [--replace] [--key PATH]" >&2
    exit 2
}

[ $# -ge 1 ] || usage
tag=$1
shift
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || usage
dry=false
replace=false
key=~/.ssh/joedocs-release
while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run) dry=true ;;
        --replace) replace=true ;;
        --key)
            [ $# -ge 2 ] && [ -n "$2" ] || usage
            key=$2
            shift
            ;;
        *) usage ;;
    esac
    shift
done
case "$key" in /*) ;; *) key=$PWD/$key ;; esac
cd "$(dirname "$0")/.."
version=${tag#v}

# Stops, with the step and the reason. $uploading says what the release may
# hold by then.
uploading=false
fail() {
    echo "sign-release: FAILED at $1: $2" >&2
    if $uploading; then
        echo "sign-release: stopped; look at the release's SHA256SUMS.sig before anyone relies on it." >&2
    else
        echo "sign-release: stopped; the release was not changed." >&2
    fi
    exit 1
}
pass() { echo "sign-release: ok   $1"; }
would() { echo "sign-release: would run: $1"; }

if ! $dry && ! [ -t 0 ] && [ "${JOEDOCS_RELEASE_TEST:-}" != 1 ]; then
    fail "the start" "signing is the maintainer's, in their own terminal (--dry-run needs none)"
fi

work=$(mktemp -d "${TMPDIR:-/tmp}/joedocs-sign-release.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/release" "$work/after"

# 1. The tag, and what the release holds.
tag_object=$(git rev-parse -q --verify "refs/tags/$tag") ||
    fail "the tag" "there is no $tag here (git fetch origin tag $tag)"
remote_tag=$(git ls-remote origin "refs/tags/$tag" | cut -f1)
[ "$tag_object" = "$remote_tag" ] ||
    fail "the tag" "$tag here is $tag_object, but on origin it is ${remote_tag:-missing}"
git verify-tag "$tag" 2>"$work/tag" || {
    cat "$work/tag" >&2
    fail "the tag" "$tag has no good signature (git tag -v $tag)"
}
commit=$(git rev-parse "$tag^{commit}")
pass "$tag has a good signature, on $commit"

assets=$(gh release view "$tag" -R "$repo" --json assets --jq '.assets[].name') ||
    fail "the release" "gh cannot read the release $tag"
archives=(
    "joedocs-$version-x86_64-unknown-linux-musl.tar.gz"
    "joedocs-$version-aarch64-unknown-linux-musl.tar.gz"
    "joedocs-$version-aarch64-apple-darwin.tar.gz"
)
for name in "${archives[@]}" SHA256SUMS; do
    grep -qxF "$name" <<<"$assets" ||
        fail "the release" "it has no $name; adding an archive changes SHA256SUMS, so sign once it is there"
done
pass "the release has its ${#archives[@]} archives and SHA256SUMS"
signed=false
grep -qxF SHA256SUMS.sig <<<"$assets" && signed=true
if $signed && ! $replace; then
    if $dry; then
        echo "sign-release: note: the release has a SHA256SUMS.sig already; the real run stops here without --replace"
    else
        fail "the release" "it has a SHA256SUMS.sig already; --replace replaces it"
    fi
fi

# 2. The checksums and the attestations.
patterns=()
for name in "${archives[@]}" SHA256SUMS; do patterns+=(-p "$name"); done
gh release download "$tag" -R "$repo" -D "$work/release" "${patterns[@]}" ||
    fail "the download" "gh could not download the release's files"
for name in "${archives[@]}"; do
    grep -qE "^[0-9a-f]{64} [ *]${name//./\\.}\$" "$work/release/SHA256SUMS" ||
        fail "the checksums" "SHA256SUMS does not list $name"
done
(cd "$work/release" && shasum -a 256 -c SHA256SUMS) ||
    fail "the checksums" "the release's files do not match its SHA256SUMS"
pass "every checksum in SHA256SUMS matches"
for name in "${archives[@]}"; do
    gh attestation verify "$work/release/$name" -R "$repo" --source-digest "$commit" >"$work/attestation" 2>&1 || {
        cat "$work/attestation" >&2
        fail "the attestation of $name" "GitHub does not attest that this repository's workflows built it from $commit"
    }
    pass "$name was built by this repository's workflows from $commit"
done

# 3. The key and the signature.
upload=(gh release upload "$tag" "$work/release/SHA256SUMS.sig" -R "$repo")
if $signed; then upload+=(--clobber); fi
if $dry; then
    would "ssh-keygen -Y sign -f $key -n $namespace SHA256SUMS"
    would "ssh-keygen -Y verify -f $signers -I $signer -n $namespace -s SHA256SUMS.sig < SHA256SUMS"
    would "gh release upload $tag SHA256SUMS.sig -R $repo$($signed && echo ' --clobber' || true)"
    echo "sign-release: dry run: every check passed; nothing was signed or uploaded"
    exit 0
fi
[ -f "$key.pub" ] || fail "the key" "there is no $key.pub (docs/release-signing.md says how to make the key)"
read -r type blob _ <"$key.pub" || true
[ "$type" = "$key_type" ] ||
    fail "the key" "$key.pub is of the type $type, not $key_type"
ssh-keygen -lf "$key.pub" >"$work/fingerprint" 2>&1 ||
    fail "the key" "ssh-keygen cannot read $key.pub; signing needs OpenSSH 10.6 or later ($(ssh -V 2>&1))"
grep -v '^#' "$signers" | grep -qF " $type $blob" ||
    fail "the key" "$key.pub is not in $signers, so nobody could check its signature"
echo "sign-release: signing with $(cat "$work/fingerprint")"
ssh-keygen -Y sign -f "$key" -n "$namespace" "$work/release/SHA256SUMS" ||
    fail "the signature" "ssh-keygen did not sign SHA256SUMS"
# Checks the signature in the directory $1 as a user does.
verify() {
    ssh-keygen -Y verify -f "$signers" -I "$signer" -n "$namespace" \
        -s "$1/SHA256SUMS.sig" <"$1/SHA256SUMS"
}
verify "$work/release" || fail "the signature" "it is not good against $signers"

# 4. The upload, and what GitHub then holds.
uploading=true
"${upload[@]}" || fail "the upload" "gh could not upload SHA256SUMS.sig; run it again with --replace if the release has it"
gh release download "$tag" -R "$repo" -D "$work/after" -p SHA256SUMS -p SHA256SUMS.sig ||
    fail "the check after the upload" "gh could not download the signature again"
cmp "$work/release/SHA256SUMS" "$work/after/SHA256SUMS" ||
    fail "the check after the upload" "SHA256SUMS changed meanwhile"
verify "$work/after" || fail "the check after the upload" "the release's SHA256SUMS.sig is not good"
pass "$tag is signed: SHA256SUMS.sig is on the release, and good"
