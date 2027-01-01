---
title: Terraform, OpenTofu and Pulumi
description: One provider for all three, built from the code.
---

One provider serves Terraform, OpenTofu and Pulumi. It is not in any registry yet, so build it
yourself.

| Resource | Manages |
|---|---|
| `podnest_project` | A project |
| `podnest_setting` | One setting of the whole install |
| `podnest_app` | An app |
| `podnest_env_var` | An environment variable of an app |
| `data.podnest_environment` | Reads an environment of a project made elsewhere |

## Build

```sh
cd terraform
go build -o ~/.podnest/bin/terraform-provider-podnest .
```

## Sign in

Set `PODNEST_ENDPOINT` to your dashboard's address, such as `https://deploy.example.com`, and `PODNEST_TOKEN` to an
[API key](/docs/teams/api-keys/).

To find the ID of your team, run `podnest api GET /teams`.

## Use it

Point Terraform at your build in `~/.terraformrc` (OpenTofu: `~/.tofurc`):

```hcl
provider_installation {
  dev_overrides { "sandipansingh/podnest" = "/home/you/.podnest/bin" }
  direct {}
}
```

Skip `init` and run `plan` and `apply`:

```hcl
terraform {
  required_providers {
    podnest = { source = "sandipansingh/podnest" }
  }
}

resource "podnest_project" "shop" {
  team_id = "team_..."
  name    = "Shop"
}
```

An app in the same file:

```hcl
resource "podnest_app" "web" {
  environment_id = podnest_project.shop.production_environment_id
  name           = "web"
  source         = { kind = "image", repo = "nginx:1.29" }
  settings       = jsonencode({ port = 80, memory_mb = 256 })
}

resource "podnest_env_var" "key" {
  service_id = podnest_app.web.id
  name       = "API_KEY"
  value      = var.api_key
}

variable "api_key" {
  type      = string
  sensitive = true
}
```

`apply` saves the app and its settings, but **does not deploy it**. Deploy it in the dashboard or with
`podnest deploy -s web`, also after a change.

For Pulumi:

```sh
pulumi package add terraform-provider ~/.podnest/bin/terraform-provider-podnest
```

## Good to know

- Terraform keeps env var values in its state file. Keep that file safe.
- Podnest never gives a secret back, so a change made outside Terraform is not noticed.
- Destroying a project or an app moves it to the bin for 7 days.
