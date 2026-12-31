# The first program in a job's container. $1 is job-started.sh and $2 is docker.sh.
set -eu
tools=/opt/podnest-ci
mkdir -p "$tools/bin"
printf '%s' "$1" >"$tools/job-started.sh"
printf '%s' "$2" >"$tools/bin/docker"
chmod 755 "$tools/job-started.sh" "$tools/bin/docker"
export PATH="$tools/bin:$PATH"
export HOME=/home/runner
export ACTIONS_RUNNER_HOOK_JOB_STARTED="$tools/job-started.sh"
cd /home/runner
exec ./run.sh
