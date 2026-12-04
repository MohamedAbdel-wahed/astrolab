data "aws_ami" "ubuntu" {
  most_recent = true
  owners      = ["099720109477"]
  filter {
    name   = "name"
    values = ["ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*"]
  }
  filter {
    name   = "virtualization-type"
    values = ["hvm"]
  }
  filter {
    name   = "architecture"
    values = ["x86_64"]
  }
}

resource "aws_instance" "bench" {
  ami                    = data.aws_ami.ubuntu.id
  instance_type          = var.instance_type
  subnet_id              = sort(data.aws_subnets.default.ids)[0]
  vpc_security_group_ids = [aws_security_group.bench.id]
  key_name               = aws_key_pair.bench.key_name

  # On-demand only: no spot block, no capacity reservation, no savings plan.
  # Two independent guarantees that this box cannot outlive its window:
  #   1. the instance terminates (not stops) when the OS shuts down
  #   2. the OS schedules its own shutdown at boot
  # Either alone is a single point of failure; together, losing SSH access does
  # not leave a 16-vCPU instance billing indefinitely.
  instance_initiated_shutdown_behavior = "terminate"

  user_data = templatefile("${path.module}/user-data.sh.tpl", {
    hard_stop_minutes = var.hard_stop_minutes
  })

  metadata_options {
    http_endpoint = "enabled"
    http_tokens   = "required"
  }

  root_block_device {
    volume_size = var.root_volume_gb
    volume_type = "gp3"
    # Must delete with the instance, or a 400 GB volume keeps billing after the
    # self-terminate and nobody is watching for it.
    delete_on_termination = true
    encrypted             = true
    tags                  = local.tags
  }

  tags = local.tags
}
