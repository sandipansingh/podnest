terraform {
  required_providers {
    podnest = { source = "sandipansingh/podnest" }
  }
}

provider "podnest" {} # PODNEST_ENDPOINT and PODNEST_TOKEN

variable "team_id" { type = string }
variable "name" { type = string }

resource "podnest_project" "test" {
  team_id = var.team_id
  name    = var.name
}

resource "podnest_setting" "name" {
  name  = "name"
  value = jsonencode(var.name)
}
