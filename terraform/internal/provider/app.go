package provider

import (
	"context"
	"encoding/json"
	"net/http"
	"net/url"
	"reflect"

	"github.com/hashicorp/terraform-plugin-framework-jsontypes/jsontypes"
	"github.com/hashicorp/terraform-plugin-framework/attr"
	"github.com/hashicorp/terraform-plugin-framework/diag"
	"github.com/hashicorp/terraform-plugin-framework/path"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/listplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/objectplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/planmodifier"
	"github.com/hashicorp/terraform-plugin-framework/resource/schema/stringplanmodifier"
	"github.com/hashicorp/terraform-plugin-framework/types"
	"github.com/hashicorp/terraform-plugin-framework/types/basetypes"
)

type appResource struct{ configured }

type appModel struct {
	ID            types.String         `tfsdk:"id"`
	EnvironmentID types.String         `tfsdk:"environment_id"`
	ProjectID     types.String         `tfsdk:"project_id"`
	ServerID      types.String         `tfsdk:"server_id"`
	Name          types.String         `tfsdk:"name"`
	Slug          types.String         `tfsdk:"slug"`
	URL           types.String         `tfsdk:"url"`
	Source        types.Object         `tfsdk:"source"`
	Settings      jsontypes.Normalized `tfsdk:"settings"`
}

type sourceModel struct {
	Kind         types.String `tfsdk:"kind"`
	ConnectionID types.String `tfsdk:"connection_id"`
	Repo         types.String `tfsdk:"repo"`
	Branch       types.String `tfsdk:"branch"`
	TagPattern   types.String `tfsdk:"tag_pattern"`
	RootDir      types.String `tfsdk:"root_dir"`
	WatchPaths   types.List   `tfsdk:"watch_paths"`
}

var sourceTypes = map[string]attr.Type{
	"kind": types.StringType, "connection_id": types.StringType, "repo": types.StringType,
	"branch": types.StringType, "tag_pattern": types.StringType, "root_dir": types.StringType,
	"watch_paths": types.ListType{ElemType: types.StringType},
}

func newAppResource() resource.Resource { return &appResource{} }

func (r *appResource) Metadata(_ context.Context, _ resource.MetadataRequest, resp *resource.MetadataResponse) {
	resp.TypeName = "podnest_app"
}

// kept is a value that stays as it is when the configuration leaves it out.
func kept(description string) schema.StringAttribute {
	return schema.StringAttribute{
		Optional:      true,
		Computed:      true,
		Description:   description,
		PlanModifiers: []planmodifier.String{stringplanmodifier.UseStateForUnknown()},
	}
}

func (r *appResource) Schema(_ context.Context, _ resource.SchemaRequest, resp *resource.SchemaResponse) {
	settings := kept("The app's settings, as jsonencode({...}).")
	settings.CustomType = jsontypes.NormalizedType{}
	resp.Schema = schema.Schema{
		Description: "An app. Destroying it moves it to Podnest's bin for 7 days.",
		Attributes: map[string]schema.Attribute{
			"id": idAttribute(),
			"environment_id": schema.StringAttribute{
				Required:      true,
				PlanModifiers: []planmodifier.String{stringplanmodifier.RequiresReplace()},
			},
			"project_id": schema.StringAttribute{Computed: true},
			"server_id":  kept("The server it runs on. Left out, the one Podnest runs on."),
			"name":       schema.StringAttribute{Required: true, Description: "Without spaces at either end."},
			"slug":       schema.StringAttribute{Computed: true},
			"url":        schema.StringAttribute{Computed: true, Description: "Always shows the live deploy."},
			"settings":   settings,
			"source": schema.SingleNestedAttribute{
				Optional:      true,
				Computed:      true,
				Description:   "Where the code or image comes from. A field left out keeps its value.",
				PlanModifiers: []planmodifier.Object{objectplanmodifier.UseStateForUnknown()},
				Attributes: map[string]schema.Attribute{
					"kind":          schema.StringAttribute{Required: true, Description: "github, git, image, upload or inline."},
					"connection_id": kept("A Git or registry connection."),
					"repo":          kept("The Git address, owner/name for GitHub, or the image name."),
					"branch":        kept("The branch to deploy."),
					"tag_pattern":   kept("Deploy tags that match."),
					"root_dir":      kept("The folder of the app in the repository."),
					"watch_paths": schema.ListAttribute{
						ElementType: types.StringType, Optional: true, Computed: true,
						PlanModifiers: []planmodifier.List{listplanmodifier.UseStateForUnknown()},
					},
				},
			},
		},
	}
}

func servicePath(id types.String) string { return "/services/" + url.PathEscape(id.ValueString()) }

// given is nil for a value that the configuration leaves out.
func given(value types.String) *string {
	if value.IsUnknown() {
		return nil
	}
	return value.ValueStringPointer()
}

func sourceOf(ctx context.Context, value types.Object, diags *diag.Diagnostics) *source {
	if value.IsNull() || value.IsUnknown() {
		return nil
	}
	var model sourceModel
	diags.Append(value.As(ctx, &model, basetypes.ObjectAsOptions{})...)
	paths := []string{}
	if !model.WatchPaths.IsNull() && !model.WatchPaths.IsUnknown() {
		diags.Append(model.WatchPaths.ElementsAs(ctx, &paths, false)...)
	}
	return &source{
		Kind: model.Kind.ValueString(), ConnectionID: given(model.ConnectionID), Repo: given(model.Repo),
		Branch: given(model.Branch), TagPattern: given(model.TagPattern),
		RootDir: model.RootDir.ValueString(), WatchPaths: paths,
	}
}

func settingsOf(value jsontypes.Normalized) json.RawMessage {
	if value.IsNull() || value.IsUnknown() {
		return nil
	}
	return json.RawMessage(value.ValueString())
}

// contains says whether everything in `part` is also in `whole`. The server may add its own
// settings to the ones it was given, and that is not a change.
func contains(whole, part any) bool {
	wanted, ok := part.(map[string]any)
	if !ok {
		return reflect.DeepEqual(whole, part)
	}
	have, ok := whole.(map[string]any)
	if !ok {
		return false
	}
	for key, value := range wanted {
		if found, ok := have[key]; !ok || !contains(found, value) {
			return false
		}
	}
	return true
}

// reset adds `null` for every setting that was there before and is not wanted any more, which puts
// it back to its default. The plan shows such a setting as removed.
func reset(before, wanted jsontypes.Normalized) json.RawMessage {
	var was, is map[string]any
	if wanted.IsUnknown() || wanted.IsNull() || json.Unmarshal([]byte(wanted.ValueString()), &is) != nil ||
		json.Unmarshal([]byte(before.ValueString()), &was) != nil || is == nil {
		return settingsOf(wanted)
	}
	for key := range was {
		if _, ok := is[key]; !ok {
			is[key] = nil
		}
	}
	all, err := json.Marshal(is)
	if err != nil {
		return settingsOf(wanted)
	}
	return all
}

func readSettings(known jsontypes.Normalized, server json.RawMessage) jsontypes.Normalized {
	if !known.IsNull() && !known.IsUnknown() {
		var part, whole any
		if json.Unmarshal([]byte(known.ValueString()), &part) == nil &&
			json.Unmarshal(server, &whole) == nil && contains(whole, part) {
			return known
		}
	}
	if len(server) == 0 {
		return jsontypes.NewNormalizedNull()
	}
	return jsontypes.NewNormalizedValue(string(server))
}

// read fills the model from the server. false means that it is gone.
func (r *appResource) read(ctx context.Context, model *appModel, diags *diag.Diagnostics) (bool, error) {
	var row service
	err := r.client.do(ctx, http.MethodGet, servicePath(model.ID), nil, &row)
	if isNotFound(err) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if row.Kind != "app" {
		diags.AddError("This is not an app", "The service "+row.ID+" is a "+row.Kind+".")
	}
	model.EnvironmentID = types.StringValue(row.EnvironmentID)
	model.ProjectID = types.StringValue(row.ProjectID)
	model.ServerID = types.StringValue(row.ServerID)
	model.Name = types.StringValue(row.Name)
	model.Slug = types.StringValue(row.Slug)
	model.URL = types.StringPointerValue(row.URL)
	model.Settings = readSettings(model.Settings, row.Settings)
	model.Source = types.ObjectNull(sourceTypes)
	if from := row.Source; from != nil {
		paths, more := types.ListValueFrom(ctx, types.StringType, append([]string{}, from.WatchPaths...))
		diags.Append(more...)
		value, more := types.ObjectValueFrom(ctx, sourceTypes, sourceModel{
			Kind: types.StringValue(from.Kind), ConnectionID: types.StringPointerValue(from.ConnectionID),
			Repo: types.StringPointerValue(from.Repo), Branch: types.StringPointerValue(from.Branch),
			TagPattern: types.StringPointerValue(from.TagPattern), RootDir: types.StringValue(from.RootDir),
			WatchPaths: paths,
		})
		diags.Append(more...)
		model.Source = value
	}
	return true, nil
}

func (r *appResource) Create(ctx context.Context, req resource.CreateRequest, resp *resource.CreateResponse) {
	var model appModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	body := newService{
		EnvironmentID: model.EnvironmentID.ValueString(), ServerID: given(model.ServerID), Kind: "app",
		Name: model.Name.ValueString(), Source: sourceOf(ctx, model.Source, &resp.Diagnostics),
		Settings: settingsOf(model.Settings),
	}
	if resp.Diagnostics.HasError() {
		return
	}
	id, err := r.client.change(ctx, http.MethodPost, "/services", body)
	if err != nil {
		resp.Diagnostics.AddError("The app was not created", err.Error())
		return
	}
	resp.Diagnostics.Append(resp.State.SetAttribute(ctx, path.Root("id"), id)...)
	model.ID = types.StringValue(id)
	found, err := r.read(ctx, &model, &resp.Diagnostics)
	if err != nil || !found {
		resp.Diagnostics.AddError("The new app could not be read", errorText(err))
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *appResource) Read(ctx context.Context, req resource.ReadRequest, resp *resource.ReadResponse) {
	var model appModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	found, err := r.read(ctx, &model, &resp.Diagnostics)
	switch {
	case err != nil:
		resp.Diagnostics.AddError("The app could not be read", err.Error())
	case !found:
		resp.State.RemoveResource(ctx)
	default:
		resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
	}
}

func (r *appResource) Update(ctx context.Context, req resource.UpdateRequest, resp *resource.UpdateResponse) {
	var model, before appModel
	resp.Diagnostics.Append(req.Plan.Get(ctx, &model)...)
	resp.Diagnostics.Append(req.State.Get(ctx, &before)...)
	body := editService{
		Name:   model.Name.ValueStringPointer(),
		Source: sourceOf(ctx, model.Source, &resp.Diagnostics), Settings: reset(before.Settings, model.Settings),
	}
	if resp.Diagnostics.HasError() {
		return
	}
	if _, err := r.client.change(ctx, http.MethodPatch, servicePath(model.ID), body); err != nil {
		resp.Diagnostics.AddError("The app was not changed", err.Error())
		return
	}
	if !model.ServerID.IsUnknown() && !model.ServerID.Equal(before.ServerID) {
		_, err := r.client.change(ctx, http.MethodPost, servicePath(model.ID)+"/move",
			moveService{ServerID: model.ServerID.ValueString()})
		if err != nil {
			resp.Diagnostics.AddError("The app was not moved", err.Error())
			return
		}
	}
	found, err := r.read(ctx, &model, &resp.Diagnostics)
	if err != nil || !found {
		resp.Diagnostics.AddError("The changed app could not be read", errorText(err))
		return
	}
	resp.Diagnostics.Append(resp.State.Set(ctx, &model)...)
}

func (r *appResource) Delete(ctx context.Context, req resource.DeleteRequest, resp *resource.DeleteResponse) {
	var model appModel
	resp.Diagnostics.Append(req.State.Get(ctx, &model)...)
	if resp.Diagnostics.HasError() {
		return
	}
	_, err := r.client.change(ctx, http.MethodDelete, servicePath(model.ID), nil)
	if err != nil && !isNotFound(err) {
		resp.Diagnostics.AddError("The app was not removed", err.Error())
	}
}

func (r *appResource) ImportState(ctx context.Context, req resource.ImportStateRequest, resp *resource.ImportStateResponse) {
	resource.ImportStatePassthroughID(ctx, path.Root("id"), req, resp)
}
