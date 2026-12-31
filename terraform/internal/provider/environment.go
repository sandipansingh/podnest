package provider

import (
	"context"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/datasource/schema"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type environmentData struct{ client *client }

type environmentModel struct {
	ID        types.String `tfsdk:"id"`
	ProjectID types.String `tfsdk:"project_id"`
	Name      types.String `tfsdk:"name"`
	Kind      types.String `tfsdk:"kind"`
}

func environmentsOf(projectID string) string {
	return "/environments?project_id=" + url.QueryEscape(projectID)
}

func newEnvironmentData() datasource.DataSource { return &environmentData{} }

func (d *environmentData) Metadata(_ context.Context, _ datasource.MetadataRequest, resp *datasource.MetadataResponse) {
	resp.TypeName = "podnest_environment"
}

func (d *environmentData) Configure(_ context.Context, req datasource.ConfigureRequest, _ *datasource.ConfigureResponse) {
	if c, ok := req.ProviderData.(*client); ok {
		d.client = c
	}
}

func (d *environmentData) Schema(_ context.Context, _ datasource.SchemaRequest, resp *datasource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "An environment of a project, for projects that this file does not change.",
		Attributes: map[string]schema.Attribute{
			"project_id": schema.StringAttribute{Required: true},
			"name":       schema.StringAttribute{Required: true},
			"id":         schema.StringAttribute{Computed: true},
			"kind":       schema.StringAttribute{Computed: true},
		},
	}
}

func (d *environmentData) Read(ctx context.Context, req datasource.ReadRequest, resp *datasource.ReadResponse) {
	var model environmentModel
	resp.Diagnostics.Append(req.Config.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	found, err := find(ctx, d.client, environmentsOf(model.ProjectID.ValueString()), func(e environment) bool {
		return e.ProjectID == model.ProjectID.ValueString() && e.Name == model.Name.ValueString()
	})
	if err != nil || found == nil {
		resp.Diagnostics.AddError("The environment could not be found", errorText(err))
		return
	}
	model.ID = types.StringValue(found.ID)
	model.Kind = types.StringValue(found.Kind)
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}
