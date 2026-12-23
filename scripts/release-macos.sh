#!/usr/bin/env bash
# Stage the two Apple Silicon assets. No installation, restart or signing secret.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  ""|--stage-only) ;;
  *) echo "usage: $0 [--stage-only]" >&2; exit 2 ;;
esac
[[ $# -le 1 && "$(uname -s)-$(uname -m)" == Darwin-arm64 ]] || { echo "Use an Apple Silicon Mac and at most one option." >&2; exit 1; }
repo="$(gh repo view --json nameWithOwner --jq .nameWithOwner)"
sha="$(git rev-parse HEAD)"
tag="v$(scripts/version.sh)"
check_source() {
  [[ -z "$(git status --porcelain)" && "$(git rev-parse HEAD)" == "$sha" &&
     "$(gh api "repos/$repo/commits/main" --jq .sha)" == "$sha" ]] ||
    { echo "Use a clean checkout of the pushed main commit." >&2; exit 1; }
}
check_source
existing="$(git ls-remote origin "refs/tags/$tag")"
if [[ -n "$existing" ]]; then
  echo "Tag $tag already exists." >&2; exit 1
fi
if gh release view "$tag" --repo "$repo" >/dev/null 2>&1; then
  echo "Release or draft $tag already exists. Resume it in Desktop release." >&2; exit 1
fi

# Keep the build outputs and Cargo cache on this Mac. A developer's auxiliary
# files, alternative core or target directory must not enter the release.
unset RCLASH_UPDATE_PRIVATE_KEY RCLASH_CONCORD_BIN RCLASH_GEODB_DIR CARGO_TARGET_DIR CARGO_BUILD_TARGET
RCLASH_UPDATE_PUBLIC_KEY="$(gh variable get RCLASH_UPDATE_PUBLIC_KEY --repo "$repo")"
[[ "$RCLASH_UPDATE_PUBLIC_KEY" =~ ^[0-9a-fA-F]{64}$ ]] || { echo "Invalid update public key." >&2; exit 1; }
export RCLASH_UPDATE_PUBLIC_KEY
export RCLASH_CONCORD_FAST=1
command -v hdiutil >/dev/null
./packaging/build-macos.sh --full-release
check_source
app=dist/macos/Rclash-CPUI.app
codesign --verify --deep --strict "$app"
for bin in MacOS/{rclash-cpui,rclash_service,rclash_script_runner} Resources/sidecar/concord; do
  lipo -verify_arch arm64 "$app/Contents/$bin"
done

prefix="Rclash-$tag-macos-arm64"
(
  cd dist/macos
  for ext in dmg zip; do
    test -s "Rclash-CPUI-macos.$ext"
    cp "Rclash-CPUI-macos.$ext" "$prefix.$ext"
  done
  notes="$(printf '%s\n' "$RCLASH_UPDATE_PUBLIC_KEY"; shasum -a 256 "$prefix.dmg" "$prefix.zip")"
  gh release create "$tag" --repo "$repo" --draft --target "$sha" --title "Rclash $tag" \
    --notes "$notes" "$prefix.dmg" "$prefix.zip"
)
if [[ "${1:-}" != --stage-only ]]; then
  gh workflow run release.yml --repo "$repo" --ref main -f "publish_tag=$tag"
fi
