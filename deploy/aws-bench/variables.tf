variable "aws_region" {
  description = "On-demand only, us-east-1 unless another region is cheaper for this instance type."
  type        = string
  default     = "us-east-1"
}

variable "instance_type" {
  description = <<-DESC
    Benchmark host. c7i.4xlarge is 16 vCPU / 32 GB; c7i.8xlarge is 32 vCPU / 64 GB.
    Requires the EC2 "Running On-Demand Standard instances" quota (L-1216C47A) to be at
    least the instance's vCPU count, plus 2 more if the m7i-flex.large dev runner is also
    running at the time.
  DESC
  type        = string
  default     = "c7i.4xlarge"
}

variable "root_volume_gb" {
  description = <<-DESC
    Sized for the scale benchmark: 100M NDJSON events (~15 GB raw, plus compacted Parquet
    and rollups), a 20 GB nginx log, the official 10M-event / 5 GB run, plus target/ with
    Polars. 400 GB leaves real headroom; running out mid-benchmark wastes the whole window.
  DESC
  type        = number
  default     = 400

  validation {
    condition     = var.root_volume_gb >= 250
    error_message = "root_volume_gb must be at least 250 GB; the 100M-event scale run alone needs well over 100 GB."
  }
}

variable "allowed_ssh_cidr" {
  description = "Operator public IP as a /32, detected by scripts/up.sh."
  type        = string

  validation {
    condition     = can(cidrhost(var.allowed_ssh_cidr, 0)) && !startswith(var.allowed_ssh_cidr, "0.0.0.0/")
    error_message = "allowed_ssh_cidr must be a restricted CIDR, normally your public IP with /32."
  }
}

variable "hard_stop_minutes" {
  description = <<-DESC
    Minutes after boot at which the instance shuts itself down. Combined with
    instance_initiated_shutdown_behavior = "terminate", this guarantees the box dies even
    if the operator loses access to it. Owner requirement: 120.
  DESC
  type        = number
  default     = 120

  validation {
    condition     = var.hard_stop_minutes > 0 && var.hard_stop_minutes <= 240
    error_message = "hard_stop_minutes must be between 1 and 240. The point is that it cannot run forever."
  }
}

variable "key_name" {
  type    = string
  default = "astrolab-bench"
}
