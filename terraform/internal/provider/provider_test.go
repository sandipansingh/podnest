package provider

import (
	"errors"
	"fmt"
	"regexp"
	"testing"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-testing/helper/resource"
	"github.com/hashicorp/terraform-plugin-testing/plancheck"
	"github.com/hashicorp/terraform-plugin-testing/terraform"
	"github.com/hashicorp/terraform-plugin-testing/tfjsonpath"
)

// These run a real `terraform` or `tofu` against the stand-in, when TF_ACC=1.
var factories = map[string]func() (tfprotov6.ProviderServer, error){
	"podnest": providerserver.NewProtocol6WithError(New("test")()),
}

func (s *standIn) config(body string) string {
	return fmt.Sprintf("provider \"podnest\" {\n endpoint = %q\n token = %q\n}\n%s", s.server.URL, testToken, body)
}

// check looks at what the server holds.
func (s *standIn) check(ok func() bool, what string) resource.TestCheckFunc {
	return func(*terraform.State) error {
		s.mu.Lock()
		defer s.mu.Unlock()
		if !ok() {
			return errors.New(what + " is not so on the server")
		}
		return nil
	}
}

func (s *standIn) only(kind string) object {
	for _, row := range s.rows[kind] {
		return row
	}
	return object{}
}

var noChanges = resource.ConfigPlanChecks{
	PostApplyPostRefresh: []plancheck.PlanCheck{plancheck.ExpectEmptyPlan()},
}

func TestProject(t *testing.T) {
	s := newStandIn(t)
	project := func(name string) string {
		return s.config(fmt.Sprintf("resource \"podnest_project\" \"p\" {\n team_id = \"team_1\"\n name = %q\n}", name))
	}
	resource.Test(t, resource.TestCase{
		ProtoV6ProviderFactories: factories,
		CheckDestroy:             s.check(func() bool { return len(s.rows["projects"]) == 0 }, "no project"),
		Steps: []resource.TestStep{
			{Config: project("Shop"), ConfigPlanChecks: noChanges, Check: resource.ComposeTestCheckFunc(
				resource.TestCheckResourceAttr("podnest_project.p", "slug", "shop"),
				s.check(func() bool { return s.only("projects")["name"] == "Shop" }, "the name Shop"),
			)},
			{Config: project("Store"), ConfigPlanChecks: noChanges, Check: resource.ComposeTestCheckFunc(
				resource.TestCheckResourceAttr("podnest_project.p", "slug", "shop"),
				s.check(func() bool { return s.only("projects")["name"] == "Store" }, "the name Store"),
			)},
			{ResourceName: "podnest_project.p", ImportState: true, ImportStateVerify: true},
			// Deleted by someone else: it is made again.
			{PreConfig: func() { s.mu.Lock(); clear(s.rows["projects"]); s.mu.Unlock() }, Config: project("Store"), ConfigPlanChecks: noChanges},
		},
	})
}

func TestAppWithEnvVars(t *testing.T) {
	s := newStandIn(t)
	app := func(project, name, branch, value, settings string) string {
		return s.config(fmt.Sprintf(`
resource "podnest_project" "p" {
  team_id = "team_1"
  name    = %q
}
data "podnest_environment" "production" {
  project_id = podnest_project.p.id
  name       = "production"
}
resource "podnest_app" "web" {
  environment_id = podnest_project.p.production_environment_id
  name           = %q
  source = {
    kind   = "git"
    repo   = "https://example.com/shop.git"
    branch = %q
  }
  settings = jsonencode(%s)
}
resource "podnest_env_var" "key" {
  service_id = podnest_app.web.id
  name       = "API_KEY"
  value      = %q
}
resource "podnest_env_var" "mode" {
  service_id = podnest_app.web.id
  name       = "MODE"
  value      = "live"
  secret     = false
}`, project, name, branch, settings, value))
	}
	secretIs := func(want string) resource.TestCheckFunc {
		return s.check(func() bool {
			for id, row := range s.rows["env-vars"] {
				if row["name"] == "API_KEY" {
					return s.secrets[id] == want
				}
			}
			return false
		}, "the secret "+want)
	}
	resource.Test(t, resource.TestCase{
		ProtoV6ProviderFactories: factories,
		CheckDestroy: s.check(func() bool {
			return len(s.rows["projects"])+len(s.rows["services"])+len(s.rows["env-vars"]) == 0
		}, "nothing left"),
		Steps: []resource.TestStep{
			{Config: app("Shop", "web", "main", "s3cret-one", "{ port = 3000, memory_mb = 256 }"), ConfigPlanChecks: resource.ConfigPlanChecks{
				PreApply: []plancheck.PlanCheck{
					plancheck.ExpectSensitiveValue("podnest_env_var.key", tfjsonpath.New("value")),
				},
				PostApplyPostRefresh: noChanges.PostApplyPostRefresh,
			}, Check: resource.ComposeTestCheckFunc(
				resource.TestCheckResourceAttr("podnest_app.web", "server_id", "srv_local"),
				resource.TestCheckResourceAttrPair("podnest_app.web", "environment_id", "data.podnest_environment.production", "id"),
				resource.TestCheckResourceAttr("podnest_app.web", "source.root_dir", ""),
				secretIs("s3cret-one"),
			)},
			// Renaming the project must not make the app again.
			{Config: app("Store", "front", "next", "s3cret-two", "{ port = 3000 }"), ConfigPlanChecks: resource.ConfigPlanChecks{
				PreApply: []plancheck.PlanCheck{
					plancheck.ExpectResourceAction("podnest_app.web", plancheck.ResourceActionUpdate),
					plancheck.ExpectResourceAction("podnest_env_var.key", plancheck.ResourceActionUpdate),
				},
				PostApplyPostRefresh: noChanges.PostApplyPostRefresh,
			}, Check: resource.ComposeTestCheckFunc(
				s.check(func() bool {
					row := s.only("services")
					return row["name"] == "front" && row["source"].(object)["branch"] == "next"
				}, "the new name and branch"),
				// A setting taken out of the file goes back to its default.
				s.check(func() bool { return s.only("services")["settings"].(object)["memory_mb"] == float64(512) }, "the default memory"),
				secretIs("s3cret-two"),
			)},
			{ResourceName: "podnest_app.web", ImportState: true, ImportStateVerify: true,
				// The server adds settings of its own, and an import shows all of them.
				ImportStateVerifyIgnore: []string{"settings"}},
			{ResourceName: "podnest_env_var.mode", ImportState: true, ImportStateVerify: true, ImportStateIdFunc: envVarID("podnest_env_var.mode")},
			// A secret value cannot be read back.
			{ResourceName: "podnest_env_var.key", ImportState: true, ImportStateVerify: true, ImportStateIdFunc: envVarID("podnest_env_var.key"),
				ImportStateVerifyIgnore: []string{"value"}},
		},
	})
}

func envVarID(name string) resource.ImportStateIdFunc {
	return func(state *terraform.State) (string, error) {
		a := state.RootModule().Resources[name].Primary.Attributes
		return a["service_id"] + "/" + a["id"], nil
	}
}

func TestSetting(t *testing.T) {
	s := newStandIn(t)
	setting := func(value string) string {
		return s.config(fmt.Sprintf("resource \"podnest_setting\" \"s\" {\n name = \"name\"\n value = jsonencode(%q)\n}", value))
	}
	resource.Test(t, resource.TestCase{
		ProtoV6ProviderFactories: factories,
		CheckDestroy:             s.check(func() bool { return len(s.values) == 0 }, "the default"),
		Steps: []resource.TestStep{
			{Config: setting("Acme"), ConfigPlanChecks: noChanges, Check: s.check(func() bool { return s.values["name"] == "Acme" }, "Acme")},
			{Config: setting("Umbrella"), ConfigPlanChecks: noChanges, Check: s.check(func() bool { return s.values["name"] == "Umbrella" }, "Umbrella")},
			{ResourceName: "podnest_setting.s", ImportState: true, ImportStateId: "name", ImportStateVerify: true, ImportStateVerifyIdentifierAttribute: "name"},
		},
	})
}

func TestAWrongKeyIsRefused(t *testing.T) {
	s := newStandIn(t)
	resource.Test(t, resource.TestCase{
		ProtoV6ProviderFactories: factories,
		Steps: []resource.TestStep{{
			Config:      fmt.Sprintf("provider \"podnest\" {\n endpoint = %q\n token = \"wrong\"\n}\nresource \"podnest_project\" \"p\" {\n team_id = \"t\"\n name = \"n\"\n}", s.server.URL),
			ExpectError: regexp.MustCompile("Sign in first"),
		}},
	})
}
