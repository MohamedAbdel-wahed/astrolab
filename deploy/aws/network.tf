data "aws_vpc" "default" {
  default = true
}

data "aws_subnets" "default" {
  filter {
    name   = "vpc-id"
    values = [data.aws_vpc.default.id]
  }
}

resource "aws_security_group" "runner" {
  name        = local.name
  description = "Astrolab runner: SSH restricted to the operator; demo HTTP/HTTPS only when enabled"
  vpc_id      = data.aws_vpc.default.id

  ingress {
    description = "SSH from the current operator IP only"
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = [var.allowed_ssh_cidr]
  }

  # Opened only when expose_demo_ports is true. The Astrolab dashboard is gated
  # in-app (Gate::authorize), but a public port with nothing behind it is still
  # surface worth not having.
  dynamic "ingress" {
    for_each = var.expose_demo_ports ? [80, 443] : []
    content {
      description      = "Public demo port ${ingress.value}"
      from_port        = ingress.value
      to_port          = ingress.value
      protocol         = "tcp"
      cidr_blocks      = ["0.0.0.0/0"]
      ipv6_cidr_blocks = ["::/0"]
    }
  }

  egress {
    description      = "Package repositories, crates.io, Go modules, Packagist, npm, container registries"
    from_port        = 0
    to_port          = 0
    protocol         = "-1"
    cidr_blocks      = ["0.0.0.0/0"]
    ipv6_cidr_blocks = ["::/0"]
  }

  tags = local.tags
}
