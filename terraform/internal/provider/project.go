package provider

import (
	"context"
	"net/http"
	"net/url"

	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/int64planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
)

type projectResource struct{ configured }

type projectModel struct {
	ID        types.String `tfsdk:"id"`
	TeamID    types.String `tfsdk:"team_id"`
	Name      types.String `tfsdk:"name"`
	Slug      types.String `tfsdk:"slug"`
	CreatedAt types.Int64  `tfsdk:"created_at"`

	ProductionEnvironmentID types.String `tfsdk:"production_environment_id"`
}

func newProjectResource() resource.Resource { return &projectResource{} }

func (r *projectResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "podnest_project"
}

func (r *projectResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	resp.Schema = schema.Schema{
		Description: "A project. Destroying it moves it to Podnest's bin for 7 days.",
		Attributes: map[string]schema.Attribute{
			"id": idAttribute(),
			"team_id": schema.StringAttribute{
				Required:      true,
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
			},
			"name": schema.StringAttribute{Required: true, Description: "Without spaces at either end."},
			"slug": schema.StringAttribute{
				Computed:      true,
				Description:   "Made from the first name. It stays when the project is renamed.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"production_environment_id": schema.StringAttribute{
				Computed: true,
				Description: "Every project has one. Put apps in it with this, not with the data source, " +
					"which would make them again whenever the project changes.",
				PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
			},
			"created_at": schema.Int64Attribute{
				Computed:      true,
				Description:   "In milliseconds since 1970.",
				PlanModifiers: []planmodifier.Int64{int64planmodifier.UseStateForUnknown()},
			},
		},
	}
}

func projectPath(id types.String) string { return "/projects/" + url.PathEscape(id.ValueString()) }

// read fills the model from the server. false means that it is gone.
func (r *projectResource) read(ctx context.Context, model *projectModel) (bool, error) {
	var row project
	err := r.client.do(ctx, http.MethodGet, projectPath(model.ID), nil, &row)
	if isNotFound(err) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	model.TeamID = types.StringValue(row.TeamID)
	model.Name = types.StringValue(row.Name)
	model.Slug = types.StringValue(row.Slug)
	model.CreatedAt = types.Int64Value(row.CreatedAt)
	production, err := find(ctx, r.client, environmentsOf(row.ID), func(e environment) bool {
		return e.Kind == "production"
	})
	if err != nil {
		return false, err
	}
	model.ProductionEnvironmentID = types.StringNull()
	if production != nil {
		model.ProductionEnvironmentID = types.StringValue(production.ID)
	}
	return true, nil
}

func (r *projectResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var model projectModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	id, err := r.client.change(ctx, http.MethodPost, "/projects",
		newProject{TeamID: model.TeamID.ValueString(), Name: model.Name.ValueString()})
	if err != nil {
		resp.Diagnostics.AddError("The project was not created", err.Error())
		return
	}
	// Saved first, so that a failed read does not leave a project Terraform forgot about.
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("id"), id)...)
	model.ID = types.StringValue(id)
	found, err := r.read(ctx, &model)
	if err != nil || !found {
		resp.Diagnostics.AddError("The new project could not be read", errorText(err))
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *projectResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var model projectModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	found, err := r.read(ctx, &model)
	switch {
	case err != nil:
		resp.Diagnostics.AddError("The project could not be read", err.Error())
	case !found:
		resp.State.RemoveResource(ctx)
	default:
		resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
	}
}

func (r *projectResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var model projectModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	_, err := r.client.change(ctx, http.MethodPatch, projectPath(model.ID), editProject{Name: model.Name.ValueString()})
	if err != nil {
		resp.Diagnostics.AddError("The project was not changed", err.Error())
		return
	}
	found, err := r.read(ctx, &model)
	if err != nil || !found {
		resp.Diagnostics.AddError("The changed project could not be read", errorText(err))
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *projectResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var model projectModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	_, err := r.client.change(ctx, http.MethodDelete, projectPath(model.ID), nil)
	if err != nil && !isNotFound(err) {
		resp.Diagnostics.AddError("The project was not removed", err.Error())
	}
}

func (r *projectResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("id"), req, resp)
}

func errorText(err error) string {
	if err == nil {
		return "It was not found."
	}
	return err.Error()
}
