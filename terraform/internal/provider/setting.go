package provider

import (
	"context"
	"encoding/json"
	"net/http"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type settingResource struct{ configured }

type settingModel struct {
	Name  types.String         `tfsdk:"name"`
	Value jsontypes.Normalized `tfsdk:"value"`
}

func newSettingResource() resource.Resource { return &settingResource{} }

func (r *settingResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "podnest_setting"
}

func (r *settingResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "One setting of the whole install. Destroying it puts the default back. Import it by name.",
		Attributes: map[string]schema.Attribute{
			"name": schema.StringAttribute{
				Required:      true,
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
			},
			"value": schema.StringAttribute{
				Required: true, CustomType: jsontypes.NormalizedType{},
				Description: "As jsonencode(...).",
			},
		},
	}
}

func (r *settingResource) set(ctx context.Context, name string, value json.RawMessage) error {
	return r.client.do(ctx, http.MethodPatch, "/settings",
		editSettings{Values: map[string]json.RawMessage{name: value}}, nil)
}

func (r *settingResource) save(ctx context.Context, model *settingModel, diags *diag.Diagnostics) bool {
	err := r.set(ctx, model.Name.ValueString(), json.RawMessage(model.Value.ValueString()))
	if err != nil {
		diags.AddError("The setting was not changed", err.Error())
	}
	return err == nil
}

func (r *settingResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var model settingModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	if !resp.Diagnostics.HasError() && r.save(ctx, &model, &resp.Diagnostics) {
		resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
	}
}

func (r *settingResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var model settingModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	if !resp.Diagnostics.HasError() && r.save(ctx, &model, &resp.Diagnostics) {
		resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
	}
}

func (r *settingResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var model settingModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	var all settingsAnswer
	if err := r.client.do(ctx, http.MethodGet, "/settings", nil, &all); err != nil {
		resp.Diagnostics.AddError("The settings could not be read", err.Error())
		return
	}
	value, ok := all.Values[model.Name.ValueString()]
	if !ok {
		resp.State.RemoveResource(ctx)
		return
	}
	model.Value = jsontypes.NewNormalizedValue(string(value))
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *settingResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var model settingModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	if err := r.set(ctx, model.Name.ValueString(), json.RawMessage("null")); err != nil {
		resp.Diagnostics.AddError("The setting was not put back", err.Error())
	}
}

func (r *settingResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("name"), req, resp)
}
