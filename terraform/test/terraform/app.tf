resource "podnest_app" "test" {
  environment_id = podnest_project.test.production_environment_id
  name           = "${var.name} web"
  source = {
    kind = "image"
    repo = "nginx:alpine"
  }
  # The second run takes memory_mb out again.
  settings = jsonencode({
    for k, v in { port = 80, memory_mb = var.name == "first" ? 256 : null } : k => v if v != null
  })
}

resource "podnest_env_var" "test" {
  service_id = podnest_app.test.id
  name       = "API_KEY"
  value      = "not-a-real-secret-${var.name}"
}
