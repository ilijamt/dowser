#!/bin/sh
# Runs dowserd with the built UI and the test target, for trying the UI in a browser.
# Drive the target from another terminal:
#   docker exec dowser-dev sh -c 'echo inc > /tmp/ctl'    (counter += 1)
#   docker exec dowser-dev sh -c 'echo print > /tmp/ctl' && docker logs --tail 1 dowser-dev
set -eu
mkfifo /tmp/ctl
# Keep a writer open so the target never sees EOF between commands.
sleep infinity > /tmp/ctl &
target < /tmp/ctl &
# DOWSER_FLAGS: extra flags, e.g. --no-auth.
exec dowserd --listen 0.0.0.0:8787 --uid=-1 --web /web --data /tmp/data ${DOWSER_FLAGS:-}
