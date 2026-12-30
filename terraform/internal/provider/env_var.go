package provider

import (
	"context"
	"net/http"
	"net/url"
	"strings"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/booldefault"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type envVarResource struct{ configured }

type envVarModel struct {
	ID        types.String `tfsdk:"id"`
	ServiceID types.String `tfsdk:"service_id"`
	Name      types.String `tfsdk:"name"`
	Value     types.String `tfsdk:"value"`
	Secret    types.Bool   `tfsdk:"secret"`
	BuildTime types.Bool   `tfsdk:"build_time"`
}

func newEnvVarResource() resource.Resource { return &envVarResource{} }

func (r *envVarResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "podnest_env_var"
}

func (r *envVarResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	replace := []planmodifier.String{stringplanmodifier.RequiresReplace()}
	resp.Schema = schema.Schema{
		Description: "An environment variable of an app. Import it as service_id/id.",
		Attributes: map[string]schema.Attribute{
			"id":         idAttribute(),
			"service_id": schema.StringAttribute{Required: true, PlanModifiers: replace},
			"name":       schema.StringAttribute{Required: true, PlanModifiers: replace},
			"value": schema.StringAttribute{
				Required: true, Sensitive: true,
				Description: "Terraform keeps it in its state file. Podnest never gives a secret one back, " +
					"so a change made outside Terraform is not noticed.",
			},
			"secret":     schema.BoolAttribute{Optional: true, Computed: true, Default: booldefault.StaticBool(true)},
			"build_time": schema.BoolAttribute{Optional: true, Computed: true, Default: booldefault.StaticBool(true)},
		},
	}
}

func envVarsPath(model envVarModel) string {
	return "/services/" + url.PathEscape(model.ServiceID.ValueString()) + "/env-vars"
}

func envVarPath(model envVarModel) string {
	return envVarsPath(model) + "/" + url.PathEscape(model.ID.ValueString())
}

func (r *envVarResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var model envVarModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	id, err := r.client.change(ctx, http.MethodPost, envVarsPath(model), newEnvVar{
		Name: model.Name.ValueString(), Value: model.Value.ValueString(),
		Secret: model.Secret.ValueBool(), BuildTime: model.BuildTime.ValueBool(),
	})
	if err != nil {
		resp.Diagnostics.AddError("The env var was not created", err.Error())
		return
	}
	model.ID = types.StringValue(id)
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *envVarResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var model envVarModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var row envVar
	err := r.client.do(ctx, http.MethodGet, envVarPath(model), nil, &row)
	if isNotFound(err) {
		resp.State.RemoveResource(ctx)
		return
	}
	if err != nil {
		resp.Diagnostics.AddError("The env var could not be read", err.Error())
		return
	}
	model.Name = types.StringValue(row.Name)
	model.Secret = types.BoolValue(row.Secret)
	model.BuildTime = types.BoolValue(row.BuildTime)
	// A secret one comes back empty, so the value in the state stays.
	if row.Value != nil {
		model.Value = types.StringValue(*row.Value)
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *envVarResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var model envVarModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	_, err := r.client.change(ctx, http.MethodPatch, envVarPath(model), editEnvVar{
		Value: model.Value.ValueString(), Secret: model.Secret.ValueBool(), BuildTime: model.BuildTime.ValueBool(),
	})
	if err != nil {
		resp.Diagnostics.AddError("The env var was not changed", err.Error())
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *envVarResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var model envVarModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	_, err := r.client.change(ctx, http.MethodDelete, envVarPath(model), nil)
	if err != nil && !isNotFound(err) {
		resp.Diagnostics.AddError("The env var was not removed", err.Error())
	}
}

func (r *envVarResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	serviceID, id, ok := strings.Cut(req.ID, "/")
	if !ok || serviceID == "" || id == "" {
		resp.Diagnostics.AddError("Wrong ID", "Import an env var as service_id/id.")
		return
	}
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("service_id"), serviceID)...)
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("id"), id)...)
}
