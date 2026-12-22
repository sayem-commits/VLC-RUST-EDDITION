#!/usr/bin/env bash
# Runs a command. If it fails, the interesting part of its output is attached to
# the run as an annotation, so the cause is visible without opening the full log.
set -o pipefail
log=$(mktemp)
"$@" 2>&1 | tee "$log"
code=$?
if [ $code -ne 0 ]; then
  body=$(grep -nE -B2 -A14 '^(error|crash:|thread .* panicked|test .*FAILED|failures:|warning: unused)' "$log" | grep -v '\(WARN\|INFO\)  ' | head -c 30000)
  [ -n "$body" ] || body=$(tail -c 8000 "$log")
  body=${body//'%'/'%25'}; body=${body//$'\r'/}; body=${body//$'\n'/'%0A'}
  echo "::error title=$1 $2 failed::$body"
fi
exit $code
