#!/bin/bash
# The user data of a solver run, filled in by aws/launch.py. It runs once, as root, at first
# boot. The instance's shutdown behaviour is terminate, so each shutdown below ends it for good.
set -euo pipefail

# The cap comes first, so that nothing below can keep the instance up past it.
shutdown -h +{{CAP_MINUTES}} "pk-run: the run's cap of {{CAP_MINUTES}} minutes"

BUCKET={{BUCKET}}
RUN={{RUN}}
WORK={{WORK}}
FLAGS={{FLAGS}}
export AWS_DEFAULT_REGION={{REGION}}
export HOME="${HOME:-/root}"

finish() {
    # However this script ends, the instance ends with it. The boot log goes to S3 first, for
    # a run that failed before its runner could say why.
    local instance
    instance=$(cat /var/lib/cloud/data/instance-id 2>/dev/null || echo unknown)
    timeout 60 aws s3 cp /var/log/cloud-init-output.log \
        "s3://$BUCKET/runs/$RUN/logs/$instance-boot.log" --only-show-errors || true
    shutdown -h now "pk-run: the user data ended"
}
trap finish EXIT

mkdir -p "$WORK/src" "$FLAGS"
aws s3 cp "s3://$BUCKET/runs/$RUN/source.tar.gz" "$WORK/source.tar.gz" --only-show-errors
tar -xzf "$WORK/source.tar.gz" -C "$WORK/src"
cd "$WORK/src/aws/instance"
python3 watchdog.py --cap-minutes {{CAP_MINUTES}} --stop-minutes {{STOP_MINUTES}} \
    --idle-minutes {{IDLE_MINUTES}} --stop-file "$FLAGS/stop" --flag "$FLAGS/capped" \
    --bucket "$BUCKET" --run "$RUN" --work "$WORK" &
python3 spot.py --stop-file "$FLAGS/stop" --flag "$FLAGS/interrupted" &
python3 runner.py --bucket "$BUCKET" --run "$RUN" --work "$WORK" --stop-file "$FLAGS/stop" \
    --interrupted "$FLAGS/interrupted" --capped "$FLAGS/capped"
