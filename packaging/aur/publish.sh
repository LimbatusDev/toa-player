#!/usr/bin/env bash
# Publish only the reviewed recipe, its generated metadata and the license.
set -euo pipefail

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n' "${AUR_SSH_PRIVATE_KEY:?Missing AUR SSH key}" > "$work/key"
unset AUR_SSH_PRIVATE_KEY
chmod 600 "$work/key"
export GIT_SSH_COMMAND="ssh -o BatchMode=yes -o IdentitiesOnly=yes -i '$work/key' \
    -o StrictHostKeyChecking=yes -o UserKnownHostsFile='$PWD/packaging/aur/known_hosts'"
git -c init.defaultBranch=master clone ssh://aur@aur.archlinux.org/toa-player-bin.git "$work/aur"

version() {
    awk '$1 == "pkgver" {v=$3} $1 == "pkgrel" {print v "-" $3}' "$1/.SRCINFO"
}

next=$(version dist)
if [[ -f "$work/aur/.SRCINFO" ]]; then
    current=$(version "$work/aur")
    # A retry or a slower build for an older tag must not roll back the package.
    if [[ "$current" == "$next" ]] || ! printf '%s\n' "$current" "$next" | sort -VC; then
        echo "AUR already has $current; skipping $next."
        exit 0
    fi
fi

cp dist/PKGBUILD dist/.SRCINFO LICENSE "$work/aur/"
cd "$work/aur"
git add PKGBUILD .SRCINFO LICENSE
git -c user.name=LimbatusDev -c user.email=contact@limbatus.com commit -m "Update toa-player-bin to $next"
git push origin HEAD:master
