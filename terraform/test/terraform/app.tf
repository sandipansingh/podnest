# Copied next to main.tf only when the server has the routes for apps.
data "podnest_environment" "production" {
  project_id = podnest_project.test.id
  name       = "production"
}

resource "podnest_app" "test" {
  environment_id = data.podnest_environment.production.id
  name           = "${var.name} web"
  source = {
    kind = "image"
    repo = "nginx:alpine"
  }
}

resource "podnest_env_var" "test" {
  service_id = podnest_app.test.id
  name       = "API_KEY"
  value      = "not-a-real-secret-${var.name}"
}
