#!/usr/bin/env bash
# Tag-filtered evidence that nothing billable survives. Exits non-zero if anything does.
set -uo pipefail
source "$(dirname "$0")/lib.sh"

echo "=============================================================="
echo " Astrolab benchmark teardown proof — $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo " Filter: tag:Project=astrolab-bench"
echo "=============================================================="
LEFT=0

echo; echo "--- Instances (terminated/shutting-down do not bill) ---"
aws ec2 describe-instances "${TAG_FILTERS[@]}" \
  --query 'Reservations[].Instances[].{Id:InstanceId,State:State.Name,Type:InstanceType}' \
  --output table
if aws ec2 describe-instances "${TAG_FILTERS[@]}" \
     --query 'Reservations[].Instances[?State.Name!=`terminated`].InstanceId' \
     --output text | grep -q .; then echo "  !! a non-terminated instance remains"; LEFT=1; fi

for kind in volumes snapshots security-groups key-pairs addresses; do
  echo; echo "--- ${kind} ---"
  case $kind in
    volumes)         Q='Volumes[].{Id:VolumeId,State:State,GiB:Size}' ;;
    snapshots)       Q='Snapshots[].{Id:SnapshotId,GiB:VolumeSize}'; EXTRA=(--owner-ids self) ;;
    security-groups) Q='SecurityGroups[].{Id:GroupId,Name:GroupName}' ;;
    key-pairs)       Q='KeyPairs[].{Name:KeyName,Id:KeyPairId}' ;;
    addresses)       Q='Addresses[].{Ip:PublicIp,Alloc:AllocationId}' ;;
  esac
  OUT=$(aws ec2 "describe-${kind}" "${TAG_FILTERS[@]}" ${EXTRA[@]+"${EXTRA[@]}"} --query "$Q" --output text 2>/dev/null)
  unset EXTRA
  if [ -n "$OUT" ]; then echo "$OUT"; echo "  !! ${kind} remain"; LEFT=1; else echo "  none"; fi
done

echo; echo "=============================================================="
if [ "$LEFT" -eq 0 ]; then
  echo " RESULT: clean — no billable astrolab-bench resources remain."
else
  echo " RESULT: RESOURCES REMAIN. They are billing. See the !! lines above."
fi
echo "=============================================================="
exit $LEFT
