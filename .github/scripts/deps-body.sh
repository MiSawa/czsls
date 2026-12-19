#!/usr/bin/env bash
# The body of the pull request of deps-pr.yml: what changed in the working tree against HEAD,
# in flake.lock, in the derivations czsls is built from and in Cargo.lock, and the files.
# Usage: deps-body.sh <snapshot> <cooldown>   (in the root of the checkout, with the changes staged)
set -euo pipefail

snapshot=$1
cooldown=$2
here=$(dirname "$0")
old=$(mktemp -d)
trap 'rm -rf "$old"' EXIT
for file in flake.lock Cargo.lock; do
  git show "HEAD:$file" >"$old/$file"
done

echo "Dependency versions recorded in \`$snapshot\`, at least $cooldown ago, merged into master."
echo "Entries changed on master since the snapshot was taken keep master's version."
echo

echo '## Flake inputs'
echo
echo '```'
# The root inputs and the revision each is locked to
# shellcheck disable=SC2016 # $lock is jq's
flake_revs='. as $lock | .nodes.root.inputs | to_entries[]
  | select(.value | type == "string")
  | [.key, ($lock.nodes[.value].locked.rev // $lock.nodes[.value].locked.narHash)] | @tsv'
join -t $'\t' -a 1 -a 2 -e '(none)' -o 0,1.2,2.2 \
  <(jq -r "$flake_revs" "$old/flake.lock" | sort) <(jq -r "$flake_revs" flake.lock | sort) |
  awk -F'\t' '$2 != $3 { print $1 ": " $2 " -> " $3 }'
echo '```'
echo

echo '## Build closure of czsls'
echo
echo 'The versions of the derivations the package is built from, with sources, patches and crates left out.'
echo
echo '```'
old_drv=$(nix eval --raw "git+file://$PWD?rev=$(git rev-parse HEAD)#packages.x86_64-linux.default.drvPath")
new_drv=$(nix eval --raw .#packages.x86_64-linux.default.drvPath)
python3 -I "$here/versions-diff.py" nix "$old_drv" "$new_drv"
echo '```'
echo

echo '## Crates'
echo
echo 'Semver-compatible updates only: a major version needs a change of Cargo.toml.'
echo
echo '```'
python3 -I "$here/versions-diff.py" cargo "$old/Cargo.lock" Cargo.lock
echo '```'
echo

echo '## Files'
echo
echo '```'
git diff --cached --stat
echo '```'
