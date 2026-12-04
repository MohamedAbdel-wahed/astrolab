variable "aws_region" {
  description = "AWS region for the Astrolab build and verification runner."
  type        = string
  default     = "us-east-1"
}

variable "instance_type" {
  description = <<-DESC
    EC2 instance type. Polars compiles are CPU-bound, so vCPU count drives build
    time more than anything else. The brief's 2 vCPU / 2 GB performance target is
    enforced inside a Docker container (`--cpus=2 --memory=2g`), so a larger host
    does NOT invalidate that benchmark.

    This account is restricted to Free Tier eligible types: `c7i.xlarge` is
    rejected with InvalidParameterCombination. The eligible set is
    m7i-flex.large (2 vCPU / 8 GB), c7i-flex.large (2 vCPU / 4 GB) and the
    t-family micro/small sizes. m7i-flex.large is the largest of those and is
    what site-scanner already uses. Its 2 vCPU happens to match the brief's
    target hardware, so the benchmark can also be run natively for comparison.
  DESC
  type        = string
  default     = "m7i-flex.large"
}

variable "root_volume_gb" {
  description = <<-DESC
    gp3 root volume. The verification suite is the sizing constraint, not the code:
    target/ with Polars (~3 GB), a 5 GB nginx log and 10M events for check 10,
    another 1 GB log plus 1M events for checks 3 and 9, PHP vendor/, the
    dashboard's node_modules/, and a Docker image.
  DESC
  type        = number
  default     = 80

  validation {
    condition     = var.root_volume_gb >= 50
    error_message = "root_volume_gb must be at least 50 GB; check 10 alone writes a 5 GB log plus 10M events."
  }
}

variable "swap_gb" {
  description = "Swap created on first boot. Linking a Polars-sized dependency tree can exceed RAM."
  type        = number
  default     = 8
}

variable "allowed_ssh_cidr" {
  description = "Operator public IP as a /32. scripts/up.sh detects and passes it on every run."
  type        = string

  validation {
    condition     = can(cidrhost(var.allowed_ssh_cidr, 0)) && !startswith(var.allowed_ssh_cidr, "0.0.0.0/")
    error_message = "allowed_ssh_cidr must be a restricted CIDR, normally your public IP with /32."
  }
}

variable "expose_demo_ports" {
  description = <<-DESC
    Open 80/443 to the world for the Laravel demo. Default false: until Phase 6
    exists there is nothing listening, and an open port with nothing behind it is
    needless surface. scripts/up.sh flips this on once the demo is deployed.
  DESC
  type        = bool
  default     = false
}

variable "key_name" {
  description = "Name under which the Terraform-generated SSH public key is registered in EC2."
  type        = string
  default     = "astrolab-verify"
}
