# Astrolab AWS runner

A build and verification runner on EC2. It exists because the verification suite does not fit on
the owner's laptop: check 10 alone writes a 5 GB nginx log plus 10M events inside a
`--cpus=2 --memory=2g` container, and checks 3 and 9 add another 1 GB log and 1M events. Peak
need is roughly 25-30 GB; the laptop had 9 GB free after a full-disk incident.

Modelled on `site-scanner/deploy/aws`, with the same shape: Terraform-generated SSH key, SSH
locked to the operator's current IP, a tagged throwaway instance, and thin wrapper scripts.

## Usage

```bash
cd deploy/aws
./scripts/up.sh                 # create/update, wait for bootstrap, print outputs
./scripts/sync.sh               # rsync the repo (excludes target/, vendor/, node_modules/, keys)
./scripts/run.sh verify         # run scripts/verify.sh on the runner
./scripts/run.sh 'cargo test --all'
./scripts/ssh.sh                # interactive shell
./scripts/logs.sh bootstrap     # bootstrap log
./scripts/down.sh stop          # stop compute billing (EBS still bills; the public IP changes)
./scripts/down.sh start
./scripts/down.sh destroy       # delete everything, irreversible

EXPOSE_DEMO=true ./scripts/up.sh   # also open 80/443 once the Phase 6 demo is deployed
```

`up.sh` re-detects your public IP every run, so a changed home IP is handled by re-running it.

## Two account constraints, both discovered by dry-run rather than by a failed apply

**1. The IAM user is tag-scoped.** It denies `ec2:CreateTags` for anything except
`Project=souq` + `Purpose=throwaway-k8s-validation`:

```
Project=astrolab           -> UnauthorizedOperation
Project=souq + Purpose=... -> would succeed
```

So this runner is tagged as the souq project, with `Name=astrolab-verify` to distinguish it in the
console. That is mislabelled but required. The clean fix is to widen the IAM policy to permit a
`Project=astrolab` tag, after which only `locals.tags` in `versions.tf` needs changing.

**2. The account is restricted to Free Tier eligible instance types.** `c7i.xlarge` fails with
`InvalidParameterCombination: The specified instance type is not eligible for Free Tier`. The
eligible set is `m7i-flex.large` (2 vCPU / 8 GB), `c7i-flex.large` (2 vCPU / 4 GB) and the
t-family micro/small sizes. `m7i-flex.large` is the largest and is the default here.

Its 2 vCPU is a coincidental benefit: it matches the brief's 2 vCPU / 2 GB benchmark target, so
check 10 can be run both natively and inside the constrained container.

## Cost

`m7i-flex.large` + 80 GB gp3 bills **while running**. `./scripts/down.sh stop` halts compute
billing; the EBS volume still bills until `destroy`. The 80 GB volume exceeds the 30 GB free-tier
allowance, so it is not free. Stop the box when no phase is running.

## Security

- SSH is restricted to the operator's detected `/32`. Never widened to `0.0.0.0/0`.
- Ports 80/443 stay **closed** until `expose_demo_ports=true`. Until Phase 6 exists nothing
  listens, and an open port with nothing behind it is needless surface.
- IMDSv2 is required (`http_tokens = "required"`), so a compromised web process cannot read
  instance credentials via IMDSv1.
- The root volume is encrypted.
- `generated/` holds the private SSH key and is gitignored, as are all `*.tfstate*` files.
  Terraform state contains resource metadata and must not be committed.
- When the demo is exposed, the Astrolab dashboard is still gated in-app
  (`Gate::authorize('viewAstrolab')`), per the constitution's "no HTTP routes by default".
  A public port is not a public dashboard.
