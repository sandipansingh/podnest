#!/bin/sh
echo "Podnest's runners have no Docker, because it would give the job control of the whole server. Run this job on GitHub's machines, with runs-on: ubuntu-latest." >&2
exit 1
