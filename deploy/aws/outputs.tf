output "public_ip" {
  description = "Public IPv4. This CHANGES across an EC2 stop/start, so re-read it after a restart."
  value       = aws_instance.runner.public_ip
}

output "instance_id" {
  value = aws_instance.runner.id
}

output "aws_region" {
  value = var.aws_region
}

output "ssh_command" {
  description = "Direct SSH. scripts/ssh.sh wraps this with the right known_hosts file."
  value       = "ssh -i ${path.module}/generated/ssh-key.pem -o StrictHostKeyChecking=accept-new ubuntu@${aws_instance.runner.public_ip}"
}

output "demo_url" {
  description = "Set once expose_demo_ports is true AND the Phase 6 demo is deployed. Until then there is nothing listening."
  value       = var.expose_demo_ports ? "http://${aws_instance.runner.public_ip}" : "(demo ports closed — nothing deployed yet)"
}

output "hourly_cost_note" {
  description = "Reminder that this box bills while running."
  value       = "${var.instance_type} + ${var.root_volume_gb}GB gp3 bills while RUNNING. Stop it with ./scripts/down.sh stop, destroy with ./scripts/down.sh destroy."
}
