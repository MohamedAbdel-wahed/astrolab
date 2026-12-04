data "aws_vpc" "default" {
  default = true
}

data "aws_subnets" "default" {
  filter {
    name   = "vpc-id"
    values = [data.aws_vpc.default.id]
  }
}

# SSH only. A benchmark host serves nothing, so there is no public port at all.
resource "aws_security_group" "bench" {
  name        = local.name
  description = "Astrolab benchmark host: SSH from the operator only, no inbound service ports"
  vpc_id      = data.aws_vpc.default.id

  ingress {
    description = "SSH from the current operator IP only"
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = [var.allowed_ssh_cidr]
  }

  egress {
    description      = "crates.io, apt, go modules, container registries"
    from_port        = 0
    to_port          = 0
    protocol         = "-1"
    cidr_blocks      = ["0.0.0.0/0"]
    ipv6_cidr_blocks = ["::/0"]
  }

  tags = local.tags
}
