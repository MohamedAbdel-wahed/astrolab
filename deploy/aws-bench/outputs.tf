output "public_ip" {
  value = aws_instance.bench.public_ip
}

output "instance_id" {
  value = aws_instance.bench.id
}

output "instance_type" {
  value = aws_instance.bench.instance_type
}

output "vcpus" {
  description = "Host vCPU count. The official benchmark is still capped at 2 inside Docker."
  value       = aws_instance.bench.instance_type
}

output "hard_stop" {
  description = "The instance terminates itself this many minutes after boot, even if unreachable."
  value       = "${var.hard_stop_minutes} minutes after boot, then TERMINATE (not stop)"
}

output "ssh_command" {
  value = "ssh -i ${path.module}/generated/ssh-key.pem -o StrictHostKeyChecking=accept-new ubuntu@${aws_instance.bench.public_ip}"
}

output "teardown" {
  value = "./scripts/down.sh   # destroys everything, then run ./scripts/teardown-proof.sh"
}
