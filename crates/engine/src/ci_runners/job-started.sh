#!/bin/bash
# GitHub's program runs this before anything from the repository. If it fails, the job ends here.
# Whatever it cannot read counts as a no.
set -euo pipefail

from=$(jq -er --arg own "$GITHUB_REPOSITORY" '
  if .pull_request then .pull_request.head.repo.full_name // "a deleted fork"
  elif .workflow_run then .workflow_run.head_repository.full_name // "a deleted fork"
  else $own end' "$GITHUB_EVENT_PATH")

if [ "${from,,}" != "${GITHUB_REPOSITORY,,}" ]; then
  echo "::error::This code comes from a fork ($from). Podnest never runs code from forks on your servers."
  exit 1
fi
