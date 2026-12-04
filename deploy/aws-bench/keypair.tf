resource "tls_private_key" "ssh" {
  algorithm = "ED25519"
}

resource "aws_key_pair" "bench" {
  key_name   = var.key_name
  public_key = tls_private_key.ssh.public_key_openssh
  tags       = local.tags
}

resource "local_sensitive_file" "private_key" {
  filename        = "${path.module}/generated/ssh-key.pem"
  content         = tls_private_key.ssh.private_key_openssh
  file_permission = "0600"
}
