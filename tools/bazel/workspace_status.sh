#!/bin/sh

# Bazel runs this in the workspace, outside the action sandbox.
sha=unknown
if [ -e .git ]; then
    sha=$(git rev-parse --verify HEAD 2>/dev/null) || sha=unknown
fi
printf 'STABLE_NOCKCHAIN_GIT_SHA %s\n' "$sha"
