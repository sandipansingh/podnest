# Terraform, OpenTofu and Pulumi

One provider for all three. It is not in any registry yet, so build it yourself.

| Resource | Manages | Import ID |
|---|---|---|
| `podnest_project` | A project | its ID |
| `podnest_setting` | One setting of the whole install | its name |
| `podnest_app` | An app | its ID |
| `podnest_env_var` | An environment variable of an app | `app_id/variable_id` |
| `data.podnest_environment` | Reads an environment, to put an app in | |

**Apps and environment variables do not work yet.** The server's routes for them are planned. The
provider is written against their description and tested against a stand-in only.

## Build

```sh
cd terraform
go build -o ~/.podnest/bin/terraform-provider-podnest .
```

## Sign in

Set `PODNEST_ENDPOINT` (the dashboard's address) and `PODNEST_TOKEN` (an API key). Or set
`endpoint` and `token` in the `provider` block. The server cannot make API keys yet.

## Terraform and OpenTofu

Point the tool at your build in `~/.terraformrc` (OpenTofu: `~/.tofurc`), with the full path:

```hcl
provider_installation {
  dev_overrides { "sandipansingh/podnest" = "/home/you/.podnest/bin" }
  direct {}
}
```

Then skip `init` and run `plan` and `apply`. [test/terraform](test/terraform) is an example.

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

## Pulumi

Pulumi uses the same provider through its
[bridge for Terraform providers](https://www.pulumi.com/registry/packages/terraform-provider/):

```sh
pulumi package add terraform-provider ~/.podnest/bin/terraform-provider-podnest
```

[test/pulumi](test/pulumi) is an example.

## Good to know

- Terraform keeps env var values in its state file, marked as sensitive. Keep that file safe.
- Podnest never gives a secret value back. A change made outside Terraform is not noticed, and the
  first apply after an import writes the value again.
- Destroying a project or an app moves it to Podnest's bin for 7 days.
- A field of `source`, or `settings`, that you remove from the file keeps its value on the server.

## Tests

```sh
go test ./...                                                        # without a Terraform
TF_ACC=1 TF_ACC_TERRAFORM_PATH="$(command -v terraform)" go test ./...  # against a stand-in
TF_ACC=1 TF_ACC_TERRAFORM_PATH="$(command -v tofu)" \
  TF_ACC_PROVIDER_HOST=registry.opentofu.org go test ./...
test/real.sh    # a real server, with terraform, tofu and pulumi
```
