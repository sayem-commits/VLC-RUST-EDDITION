#!/usr/bin/env bash
# Temporary: stores a folder as an unnamed object in the repository and tells its number.
set -e
tar -C "$1" -czf /tmp/send.tgz . 2>/dev/null || tar -C "$1" -czf send.tgz .
f=/tmp/send.tgz; [ -f $f ] || f=send.tgz
base64 < $f | tr -d '\r\n' > b64.txt
printf '{"encoding":"base64","content":"' > body.json; cat b64.txt >> body.json; printf '"}' >> body.json
sha=$(gh api "repos/$GITHUB_REPOSITORY/git/blobs" --input body.json --jq .sha)
echo "::notice title=$2::$sha"
