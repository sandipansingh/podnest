package provider

import (
	"encoding/json"
	"os"
	"reflect"
	"slices"
	"strings"
	"testing"
)

// The provider must send and read exactly what the server describes, also for routes that are
// only planned. `make api` writes that description.
func TestMatchesTheAPIDescription(t *testing.T) {
	text, err := os.ReadFile("../../../dashboard/src/api/openapi.json")
	if err != nil {
		t.Fatal(err)
	}
	var api struct {
		Paths      map[string]map[string]any
		Components struct {
			Schemas map[string]struct {
				Properties map[string]any
				Required   []string
			}
		}
	}
	if err := json.Unmarshal(text, &api); err != nil {
		t.Fatal(err)
	}
	for _, line := range routesUsed {
		method, path, _ := strings.Cut(line, " ")
		if _, ok := api.Paths[path][strings.ToLower(method)]; !ok {
			t.Errorf("the server has no %s", line)
		}
	}
	for name, sent := range map[string]any{
		"NewProject": newProject{}, "EditProject": editProject{}, "NewService": newService{},
		"EditService": editService{}, "MoveService": moveService{}, "NewEnvVar": newEnvVar{},
		"EditEnvVar": editEnvVar{}, "EditSettings": editSettings{},
		"Project": project{}, "Service": service{}, "SourceSpec": source{}, "EnvVar": envVar{},
		"Environment": environment{}, "Settings": settingsAnswer{},
	} {
		schema, ok := api.Components.Schemas[name]
		if !ok {
			t.Errorf("the server has no type %s", name)
			continue
		}
		var fields []string
		kind := reflect.TypeOf(sent)
		for i := range kind.NumField() {
			field, _, _ := strings.Cut(kind.Field(i).Tag.Get("json"), ",")
			fields = append(fields, field)
			if _, ok := schema.Properties[field]; !ok {
				t.Errorf("%s has no field %s", name, field)
			}
		}
		if strings.HasPrefix(name, "New") || strings.HasPrefix(name, "Edit") || name == "SourceSpec" {
			for _, field := range schema.Required {
				if !slices.Contains(fields, field) {
					t.Errorf("%s needs the field %s", name, field)
				}
			}
		}
	}
}
