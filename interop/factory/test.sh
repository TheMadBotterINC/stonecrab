#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
cd "$(dirname "$0")"
export PYTHONDONTWRITEBYTECODE=1
export COVERAGE_FILE
COVERAGE_FILE=$(mktemp)
trap 'rm -f "$COVERAGE_FILE"' EXIT
python -m coverage run --branch --source=. --omit='*/test_*.py' -m unittest discover -v
python -m coverage report --show-missing --fail-under=100
