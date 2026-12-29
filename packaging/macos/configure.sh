#!/usr/bin/env bash
# Run locally on macOS. gh prompts for each value without echoing it.
set -euo pipefail
if [[ $# != 1 || ! -s "$1" ]]; then
    echo "Usage: bash packaging/macos/configure.sh /path/to/Developer-ID-Application.p12" >&2
    exit 1
fi

repo=LimbatusDev/toa-player
environment=macos-signing
policy=$(gh api "repos/$repo/environments/$environment/deployment-branch-policies" \
    --jq '.branch_policies[] | [.type, .name] | join(":")')
if [[ "$policy" != 'tag:v*' ]]; then
    echo "Restrict the $environment environment to v* tags before adding secrets." >&2
    exit 1
fi

for name in DEVELOPER_ID_CERTIFICATE_PASSWORD APPLE_ID APPLE_TEAM_ID APP_PASSWORD; do
    echo "Set $name for $repo ($environment)"
    gh secret set "$name" --repo "$repo" --env "$environment"
done
base64 -i "$1" | gh secret set DEVELOPER_ID_CERTIFICATE_P12 --repo "$repo" --env "$environment"
