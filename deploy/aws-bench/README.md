# Astrolab benchmark host

A short-lived, large on-demand instance for the four workloads the owner specified. Kept separate
from `deploy/aws` (the dev runner) so billing is attributable and so a benchmark run can never be
confused with a development box that is allowed to persist.

**Not launched until there is something to benchmark.** Workloads 1 and 2 need the engine binary
(Phase 2d) and the data generator plus compaction (Phase 2e). Launching 16 vCPU to measure code
that does not yet execute a query would burn money for nothing.

## The four workloads

| # | Workload | Constraint |
| --- | --- | --- |
| 1 | **Official benchmark** — 10M events daily-revenue, 5 GB nginx slowest-endpoints | Inside `docker --cpus=2 --memory=2g`. **The target is unchanged**, so a bigger host does not invalidate the figure. Report wall time and peak RSS. |
| 2 | **Scale benchmark** — 100M events + 20 GB nginx log | Uncapped, plus a second run at `--cpus=4 --memory=8g`. Report time, peak RSS and throughput in events/sec. |
| 3 | **Mutation testing** — `cargo mutants` on the core | Full parallelism (`-j` = vCPU count). |
| 4 | **Data generation and release builds** | |

## Usage

```bash
cd deploy/aws-bench
./scripts/up.sh                 # launch; arms a self-terminate at boot
./scripts/sync.sh               # push the repo
./scripts/run.sh 'cargo build --release'
./scripts/fetch-results.sh      # PULL RESULTS FIRST — they die with the volume
./scripts/down.sh               # destroy
./scripts/teardown-proof.sh     # tag-filtered evidence nothing billable survives
```

`fetch-results.sh` before `down.sh` is not a nicety: the 400 GB volume has
`delete_on_termination = true`, so anything not copied off is gone. `down.sh` refuses to run
without confirmation when `./results` is empty.

## Two independent hard stops

A 16-vCPU instance left running by accident is the expensive failure mode here, so there are two
mechanisms and either one suffices:

1. `instance_initiated_shutdown_behavior = "terminate"` — an OS shutdown terminates rather than
   stops the instance, so it stops billing and releases its volume.
2. `shutdown -h +120` armed in user-data **before anything that can fail**, so a broken bootstrap,
   a hung benchmark or lost SSH access still ends in termination.

The root volume has `delete_on_termination = true`; without it a 400 GB gp3 would keep billing
after the self-terminate with nobody watching.

## Cost

On-demand only — no spot, no reserved, no savings plan, no other paid services. `us-east-1`.
Roughly, on-demand list price: `c7i.4xlarge` about $0.714/hr, `c7i.8xlarge` about $1.428/hr, plus
400 GB gp3 at about $0.08/GB-month (about $0.044/hr prorated). A full 2-hour window on
`c7i.4xlarge` is therefore on the order of **$1.50**. Confirm against the current price list; these
are indicative, not quoted.

## Known constraint: the vCPU quota cannot be pre-checked

`servicequotas:GetServiceQuota` is denied to this IAM user, and **`RunInstances --dry-run` does not
validate quotas** — it only checks permissions and parameters. So a real launch is the first time
the quota is tested.

`c7i.4xlarge` needs **16** vCPUs of the EC2 "Running On-Demand Standard (A, C, D, H, I, M, R, T, Z)
instances" quota, code **`L-1216C47A`**, and **18** if the `m7i-flex.large` dev runner is running at
the same time. `c7i.8xlarge` needs 32, or 34 alongside the dev runner.

If a launch fails with `VcpuLimitExceeded`, that is the quota to raise, and the required value is
above. Per the owner's instruction the increase is **not** requested automatically.

## Tags

Everything carries `Project=astrolab-bench` and `Purpose=benchmark`, which the owner's widened IAM
policy permits as of 2026-12-04 (verified by dry-run for `CreateSecurityGroup`, `RunInstances` and
`CreateKeyPair`). `teardown-proof.sh` filters on exactly those tags, so the proof is only as good
as the tagging — any resource created without them would not appear in it.

## Security

SSH only, restricted to the operator's detected `/32`. **No inbound service ports at all** — a
benchmark host serves nothing. IMDSv2 required, root volume encrypted, private key written to
gitignored `generated/`.
