#!/usr/bin/env bash
# RUP-8: build the Cloud Build source tarball for rup8-cloudbuild.yaml (no repo access in Cloud Build, so the source is a tarball
# in the TEST bucket). Layout: weftos/{Cargo.toml (minimal root), crates/weftos-pq-sign, tools/weftos-seed-store}, ruflo/ (git's
# view of the worktree: tracked + untracked-not-ignored, working-tree content), state/ruflo-ui.json (importer state, for a delta).
# usage: make-src.sh <weftos worktree> <source worktree> <importer state.json> <out.tgz>
set -euo pipefail
W=$1; SRC=$2; ST=$3; OUT=$4; S=$(mktemp -d)
mkdir -p "$S/weftos/crates" "$S/weftos/tools" "$S/ruflo" "$S/state"
{ printf '# minimal root so crates/weftos-pq-sign resolves its workspace = true keys (copied from weftos/Cargo.toml @ %s)\n[workspace]\nresolver = "2"\nmembers = ["crates/weftos-pq-sign"]\nexclude = ["tools/weftos-seed-store"]\n\n' "$(git -C "$W" rev-parse --short HEAD)"
  awk '/^\[/{p=($0=="[workspace.package]"||$0=="[workspace.dependencies]")} p' "$W/Cargo.toml"; } > "$S/weftos/Cargo.toml"
cp -R "$W/crates/weftos-pq-sign" "$S/weftos/crates/"
rsync -a --exclude target --exclude cloudbuild "$W/tools/weftos-seed-store" "$S/weftos/tools/"
git -C "$SRC" ls-files -z --cached --others --exclude-standard | rsync -a --from0 --ignore-missing-args --files-from=- "$SRC"/ "$S/ruflo/"
cp "$ST" "$S/state/ruflo-ui.json"
COPYFILE_DISABLE=1 tar -czf "$OUT" --no-xattrs -C "$S" .   # --no-xattrs: macOS provenance xattrs flood the Cloud Build log otherwise
rm -rf "$S"; ls -l "$OUT"
