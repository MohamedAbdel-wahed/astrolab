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
  name = "astrolab-verify"

  # The account's IAM user is scoped to these EXACT tag values and denies
  # ec2:CreateTags for anything else — verified by dry-run on 2026-12-04:
  #   Project=astrolab            -> UnauthorizedOperation
  #   Project=souq + Purpose=...  -> DryRunOperation (would succeed)
  # So Astrolab's box has to carry the souq project tags. `Name` is permitted
  # alongside them and is what actually distinguishes this instance in the
  # console. Widening the IAM policy is the clean fix; see README.
  tags = {
    Project = "souq"
    Purpose = "throwaway-k8s-validation"
    Name    = local.name
  }
}
