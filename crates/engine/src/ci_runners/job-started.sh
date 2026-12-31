#!/bin/bash
# GitHub's program runs this before anything from the repository. Whatever it cannot read counts as
# a no. A failed step alone does not end a job: steps with "if: always()" would still run. So a no
# ends the whole container.
set -euo pipefail

finish() {
  [ $? -eq 0 ] && return
  echo "::error::Podnest stopped this job before it ran, and its container with it."
  # Only in a job's container, because it ends every program. The log gets a moment to be sent.
  if [ -e /opt/podnest-ci/job-started.sh ]; then
    sleep 5 || true
    kill -KILL -1
  fi
}
trap finish EXIT

from=$(jq -er --arg own "$GITHUB_REPOSITORY" '
  if .pull_request then .pull_request.head.repo.full_name // "a deleted fork"
  elif .workflow_run then .workflow_run.head_repository.full_name // "a deleted fork"
  else $own end' "$GITHUB_EVENT_PATH")

if [ "${from,,}" != "${GITHUB_REPOSITORY,,}" ]; then
  echo "::error::This code comes from a fork ($from). Podnest never runs code from forks on your servers."
  exit 1
fi
