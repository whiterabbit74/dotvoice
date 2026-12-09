#!/bin/sh
# Download the speaker's programs from GitHub Releases into bin/ (no Docker needed).
#   tools/fetch-release.sh            latest release
#   tools/fetch-release.sh v0.2.0     a given tag
# Files: dotvoice-armv7, dropbear-armv7, shairport-sync-armv7, each checked
# against its .sha256 from the same release. The repository comes from
# `git remote get-url origin`; DV_REPO=owner/name overrides it.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TAG=${1:-latest}
REPO=${DV_REPO:-$(git -C "$ROOT" remote get-url origin 2>/dev/null |
  sed -n 's#.*github\.com[:/]\([^/]*/[^/]*\)$#\1#p' | sed 's#\.git$##')}
[ -n "$REPO" ] || { echo "error: set DV_REPO=owner/name (origin is not on GitHub)" >&2; exit 1; }
case "$TAG" in
  latest) URL="https://github.com/$REPO/releases/latest/download" ;;
  *[!A-Za-z0-9._-]*) echo "error: bad tag $TAG" >&2; exit 2 ;;
  *) URL="https://github.com/$REPO/releases/download/$TAG" ;;
esac
sha() { { sha256sum "$1" 2>/dev/null || shasum -a 256 "$1"; } | cut -d' ' -f1; }

mkdir -p "$ROOT/bin"
cd "$ROOT/bin"
for f in dotvoice-armv7 dropbear-armv7 shairport-sync-armv7; do
  curl -fsSL -o "$f.sha256.part" "$URL/$f.sha256" || { rm -f "$f.sha256.part"; echo "error: no $f in $REPO $TAG (a fork without releases? DV_REPO=whiterabbit74/dotvoice)" >&2; exit 1; }
  curl -fL --progress-bar -o "$f.part" "$URL/$f" || { rm -f "$f.part" "$f.sha256.part"; echo "error: download of $f failed" >&2; exit 1; }
  want=$(cut -d' ' -f1 < "$f.sha256.part")
  got=$(sha "$f.part")
  [ "$got" = "$want" ] || { rm -f "$f.part" "$f.sha256.part"; echo "error: $f checksum mismatch ($got)" >&2; exit 1; }
  chmod 755 "$f.part"
  mv "$f.part" "$f" && mv "$f.sha256.part" "$f.sha256"
  echo "bin/$f ok"
done
echo "from $REPO $TAG"
