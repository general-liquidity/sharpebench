#!/usr/bin/env bash
# Leak scan over the repository's own agent inputs.
#
# Searches every prompt, example and context input that
# scripts/leak-scan-context.json declares for the repository-wide canary and
# every case's own canary (suites/case-canaries.json), and checks that every
# fixture root and case still carries its marker. A published canary in an
# input an agent is given means benchmark data was copied into that input.
#
# Exit 0: clean. Exit 1: a canary was found; each path and line is printed.
# Exit 2: an input or the register was refused. Runs offline: it reads the
# checkout and calls no service. The scheduled workflow
# .github/workflows/leak-scan.yml runs this script; run it locally from any
# directory inside the checkout with `bash scripts/leak-scan.sh`.
set -euo pipefail

cd "$(dirname "$0")/.."
PYTHON="${PYTHON:-python3}"

"$PYTHON" scripts/check-fixture-canary.py

status=0
cargo run --quiet --locked -p sharpebench -- context-scan \
  --manifest scripts/leak-scan-context.json \
  --base . \
  --public-only \
  --case-canaries suites/case-canaries.json || status=$?

if [ "$status" -eq 1 ]; then
  echo "::error title=Canary leak::a published canary is in the repository's own agent inputs; the hits are listed above"
elif [ "$status" -ne 0 ]; then
  echo "::error title=Leak scan refused::the leak scan could not run; the refusal is printed above"
fi
exit "$status"
