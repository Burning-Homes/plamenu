#!/bin/sh
set -eu
cargo fmt --all -- --check
shellcheck dev scripts/*.sh scripts/ci/*.sh docs/examples/*.sh \
  e2e/peers/dev e2e/peers/provision.sh e2e/peers/songhive-test/peer e2e/peers/pixelfed-test/peer \
  e2e/peers/discourse-test/entrypoint.sh e2e/peers/hubzilla-test/entrypoint.sh \
  e2e/peers/pleroma-test/docker-entrypoint.sh e2e/peers/pleroma-upstream-test/entrypoint-seed.sh
python3 scripts/ci/check-static.py
python3 scripts/check-localization.py
python3 scripts/update-gate-inventory.py --check-sources
python3 e2e/tools/federation_coverage.py
python3 scripts/accessibility-evidence.py matrix
# Match e2e/pyproject.toml even when Ruff falls back to its version's default.
ruff check --target-version py312 e2e
ruff format --check --target-version py312 e2e
cargo deny --locked fetch all
cargo deny --locked check --deny warnings
python3 scripts/ci/check-contribution.py
gitleaks git --redact --no-banner .
./scripts/check-public-tree.sh
