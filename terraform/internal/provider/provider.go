// Package provider is the Terraform provider for Podnest.
package provider

import (
	"cmp"
	"context"
	"os"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/provider/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	resourceschema "github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type podnest struct{ version string }

type settingsModel struct {
	Endpoint types.String `tfsdk:"endpoint"`
	Token    types.String `tfsdk:"token"`
}

// New gives the provider of this version.
func New(version string) func() provider.Provider {
	return func() provider.Provider { return &podnest{version: version} }
}

func (p *podnest) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName, resp.Version = "podnest", p.version
}

func (p *podnest) Schema(_ context.Context, _ provider.SchemaRequest, resp *provider.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "Manages a Podnest server.",
		Attributes: map[string]schema.Attribute{
			"endpoint": schema.StringAttribute{
				Optional:    true,
				Description: "The dashboard's address, such as https://deploy.example.com. Or PODNEST_ENDPOINT.",
			},
			"token": schema.StringAttribute{
				Optional:    true,
				Sensitive:   true,
				Description: "An API key. Or PODNEST_TOKEN.",
			},
		},
	}
}

func (p *podnest) Configure(ctx context.Context, req provider.ConfigureRequest, resp *provider.ConfigureResponse) {
	var given settingsModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &given)...)
	if resp.Diagnostics.HasError() {
		return
	}
	for name, value := range map[string]types.String{"endpoint": given.Endpoint, "token": given.Token} {
		if value.IsUnknown() {
			resp.Diagnostics.AddAttributeError(path.Root(name), "Not known yet",
				"The "+name+" of the provider must be known before anything is planned.")
		}
	}
	endpoint := cmp.Or(given.Endpoint.ValueString(), os.Getenv("PODNEST_ENDPOINT"))
	token := cmp.Or(given.Token.ValueString(), os.Getenv("PODNEST_TOKEN"))
	if token == "" {
		resp.Diagnostics.AddAttributeError(path.Root("token"), "No API key",
			"Set token in the provider block, or PODNEST_TOKEN.")
	}
	if resp.Diagnostics.HasError() {
		return
	}
	c, err := newClient(endpoint, token, p.version)
	if err != nil {
		resp.Diagnostics.AddAttributeError(path.Root("endpoint"), "Wrong endpoint", err.Error())
		return
	}
	resp.ResourceData, resp.DataSourceData = c, c
}

func (p *podnest) Resources(context.Context) []func() resource.Resource {
	return []func() resource.Resource{newProjectResource, newAppResource, newEnvVarResource, newSettingResource}
}

func (p *podnest) DataSources(context.Context) []func() datasource.DataSource {
	return []func() datasource.DataSource{newEnvironmentData}
}

// configured is embedded by every resource, to get the client.
type configured struct{ client *client }

func (r *configured) Configure(_ context.Context, req resource.ConfigureRequest, _ *resource.ConfigureResponse) {
	if c, ok := req.ProviderData.(*client); ok {
		r.client = c
	}
}

// idAttribute is the ID the server gives, which never changes.
func idAttribute() resourceschema.StringAttribute {
	return resourceschema.StringAttribute{
		Computed:      true,
		PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
	}
}
