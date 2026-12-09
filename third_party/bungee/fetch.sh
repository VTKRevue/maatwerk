#!/usr/bin/env bash
# fetch.sh: materialise the pinned Bungee sources (pin.env) for crates/mw-stretch/build.rs.
#
# Usage: third_party/bungee/fetch.sh [--from <existing bungee git clone>] [--dest <dir>] [--update-hash]
#
#   --from DIR     take the git objects from an existing local clone (with initialised submodules) instead of
#                  downloading. The pinned commits must be present there; the content is still checked.
#   --dest DIR     output directory (default: $MW_BUNGEE_SRC, else $MW_DEPS/bungee-v$BUNGEE_VERSION).
#   --update-hash  write the tree hash into pin.env instead of checking it (only when changing the pin).
#
# Result: a plain source tree (no .git, ~25 MB) with Bungee at BUNGEE_COMMIT and the submodules eigen, pffft and
# cxxopts at their pinned commits under submodules/, exported with `git archive` (committed content only, so a
# dirty work tree in --from cannot leak in). Checks, in order: every pinned commit exists; Bungee's tag resolves
# to BUNGEE_COMMIT (when downloading); Bungee's gitlinks name exactly the pinned submodule commits; the sha256 of
# the exported tree equals BUNGEE_TREE_SHA256. A stamp file `.mw-pin` records the commit and the tree hash;
# build.rs compares it with pin.env (it does not re-hash the tree). The tree is made read-only (chmod -R a-w),
# so it cannot drift from the hash by accident; running fetch.sh on an existing tree re-verifies the hash.
# Nothing is written into the repository except with --update-hash.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PIN="$HERE/pin.env"
# shellcheck source=pin.env
. "$PIN"

FROM="" DEST="" UPDATE_HASH=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --from) FROM="$(cd "$2" && pwd)"; shift 2 ;;
    --dest) DEST="$2"; shift 2 ;;
    --update-hash) UPDATE_HASH=1; shift ;;
    -h|--help) sed -n '2,17p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "fetch.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
done
if [[ -z "$DEST" ]]; then
  if [[ -n "${MW_BUNGEE_SRC:-}" ]]; then DEST="$MW_BUNGEE_SRC"
  elif [[ -n "${MW_DEPS:-}" ]]; then DEST="$MW_DEPS/bungee-v$BUNGEE_VERSION"
  else echo "fetch.sh: set MW_DEPS (source scripts/env.sh) or pass --dest" >&2; exit 2
  fi
fi
[[ "${MW_PROTECT_HOME:-}" == 1 ]] && case "$DEST" in "$HOME"/*) echo "fetch.sh: refusing to write into \$HOME (quota): $DEST" >&2; exit 2 ;; esac

# tree_list <dir>: "sha256  ./path" for every file except the stamp, C-sorted. The sed makes the lines the same on
# Windows, where Git Bash's sha256sum reads in binary mode and writes "sha256 *./path".
tree_list() {
  (cd "$1" && find . -type f ! -path ./.mw-pin -print0 | LC_ALL=C sort -z | xargs -0 sha256sum \
    | sed -E 's/^([0-9a-f]{64}) [ *]/\1  /')
}
tree_hash() { tree_list "$1" | sha256sum | cut -d' ' -f1; }  # tree_hash <dir>: sha256 of tree_list

if [[ -e "$DEST" ]]; then
  [[ -f "$DEST/.mw-pin" ]] || { echo "fetch.sh: $DEST exists but has no .mw-pin stamp; remove it by hand" >&2; exit 1; }
  have="$(tree_hash "$DEST")"
  if [[ "$have" == "$BUNGEE_TREE_SHA256" ]] && grep -qx "BUNGEE_TREE_SHA256=$have" "$DEST/.mw-pin"; then
    echo "fetch.sh: $DEST already matches the pin (tree sha256 $have)"; exit 0
  fi
  echo "fetch.sh: $DEST does not match the pin (tree sha256 $have, want $BUNGEE_TREE_SHA256)." >&2
  echo "          Remove it by hand (chmod -R u+w -- '$DEST' && rm -r -- '$DEST') and run fetch.sh again." >&2
  exit 1
fi

mkdir -p "$(dirname "$DEST")"
WORK="$(mktemp -d "$(dirname "$DEST")/.bungee-fetch.XXXXXX")"
trap 'chmod -R u+w -- "${WORK:?}" 2>/dev/null; rm -rf -- "${WORK:?}"' EXIT
STAGE="$WORK/stage"
mkdir -p "$STAGE"

# repo_for <name> <url> <commit> → prints a git dir that contains <commit>
repo_for() {
  local name="$1" url="$2" commit="$3" dir
  if [[ -n "$FROM" ]]; then
    if [[ "$name" == bungee ]]; then dir="$FROM"; else dir="$FROM/submodules/$name"; fi
    git -C "$dir" cat-file -e "$commit^{commit}" 2>/dev/null \
      || { echo "fetch.sh: commit $commit ($name) not found in $dir" >&2; return 1; }
  else
    dir="$WORK/git-$name"
    git init -q "$dir"
    # Shallow fetch by commit id (GitHub allows it); fall back to a full fetch for servers that do not.
    if ! git -C "$dir" fetch -q --depth 1 "$url" "$commit" 2>/dev/null; then
      echo "fetch.sh: shallow fetch of $name by commit failed; fetching full history" >&2
      git -C "$dir" fetch -q "$url" '+refs/heads/*:refs/remotes/origin/*' '+refs/tags/*:refs/tags/*'
    fi
    git -C "$dir" cat-file -e "$commit^{commit}" \
      || { echo "fetch.sh: commit $commit not available from $url" >&2; return 1; }
  fi
  echo "$dir"
}

echo "fetch.sh: Bungee $BUNGEE_TAG ($BUNGEE_COMMIT) → $DEST${FROM:+ (objects from $FROM)}"
BREPO="$(repo_for bungee "$BUNGEE_URL" "$BUNGEE_COMMIT")"
if [[ -z "$FROM" ]]; then  # the tag must point at the pinned commit (protects against a moved tag in the pin)
  git -C "$BREPO" fetch -q --depth 1 "$BUNGEE_URL" "refs/tags/$BUNGEE_TAG:refs/tags/$BUNGEE_TAG"
fi
tagged="$(git -C "$BREPO" rev-parse "$BUNGEE_TAG^{commit}")"
[[ "$tagged" == "$BUNGEE_COMMIT" ]] || { echo "fetch.sh: tag $BUNGEE_TAG is $tagged, pin says $BUNGEE_COMMIT" >&2; exit 1; }
git -C "$BREPO" -c core.autocrlf=false -c core.eol=lf archive --format=tar "$BUNGEE_COMMIT" | tar -x -C "$STAGE"

for spec in "eigen $EIGEN_URL $EIGEN_COMMIT" "pffft $PFFFT_URL $PFFFT_COMMIT" "cxxopts $CXXOPTS_URL $CXXOPTS_COMMIT"; do
  read -r name url commit <<<"$spec"
  # The gitlink in Bungee's tree must name the pinned submodule commit.
  link="$(git -C "$BREPO" ls-tree "$BUNGEE_COMMIT" "submodules/$name" | awk '$2 == "commit" {print $3}')"
  [[ "$link" == "$commit" ]] || { echo "fetch.sh: Bungee pins $name at '$link', pin.env says $commit" >&2; exit 1; }
  srepo="$(repo_for "$name" "$url" "$commit")"
  mkdir -p "$STAGE/submodules/$name"
  git -C "$srepo" -c core.autocrlf=false -c core.eol=lf archive --format=tar "$commit" | tar -x -C "$STAGE/submodules/$name"
done

HASH="$(tree_hash "$STAGE")"
if [[ $UPDATE_HASH -eq 1 ]]; then
  sed -i "s/^BUNGEE_TREE_SHA256=.*/BUNGEE_TREE_SHA256=$HASH/" "$PIN"
  echo "fetch.sh: pin.env updated: BUNGEE_TREE_SHA256=$HASH"
elif [[ "$HASH" != "$BUNGEE_TREE_SHA256" ]]; then
  echo "fetch.sh: tree sha256 $HASH does not match the pin $BUNGEE_TREE_SHA256" >&2
  echo "fetch.sh: $(tree_list "$STAGE" | wc -l) files; the first lines of the list:" >&2
  tree_list "$STAGE" | head -5 >&2
  exit 1
fi
printf 'BUNGEE_COMMIT=%s\nBUNGEE_TREE_SHA256=%s\n' "$BUNGEE_COMMIT" "$HASH" >"$STAGE/.mw-pin"
# Read-only, so edits to the pinned sources need a deliberate chmod. The top directory stays writable until it
# has moved: renaming a directory to another parent needs write permission on it (its ".." entry changes).
chmod -R a-w "$STAGE"
chmod u+w "$STAGE"
mv -T "$STAGE" "$DEST"
chmod a-w "$DEST"
echo "fetch.sh: done: $DEST ($(du -sh "$DEST" | cut -f1), tree sha256 $HASH)"
