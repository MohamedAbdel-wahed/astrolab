terraform {
  required_version = ">= 1.5"
  required_providers {
    aws   = { source = "hashicorp/aws", version = "~> 5.0" }
    local = { source = "hashicorp/local", version = "~> 2.4" }
    tls   = { source = "hashicorp/tls", version = "~> 4.0" }
  }
}

provider "aws" {
  region = var.aws_region
}

locals {
  name = "astrolab-bench"

  # Owner-mandated tags for the benchmark run, kept separate from the dev runner so
  # billing is attributable. REQUIRES the IAM policy to permit ec2:CreateTags with
  # these values — as of 2026-12-04 it does not (see README).
  tags = {
    Project = "astrolab-bench"
    Purpose = "benchmark"
    Name    = local.name
  }
}
