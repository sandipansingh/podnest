package provider

import "encoding/json"

// The routes and JSON types of the API that the provider uses. A test compares them with
// dashboard/src/api/openapi.json, so keep the list complete.
var routesUsed = []string{
	"POST /projects", "GET /projects/{id}", "PATCH /projects/{id}", "DELETE /projects/{id}",
	"GET /environments",
	"POST /services", "GET /services/{id}", "PATCH /services/{id}", "DELETE /services/{id}",
	"POST /services/{id}/move",
	"POST /services/{id}/env-vars", "GET /services/{id}/env-vars/{item}",
	"PATCH /services/{id}/env-vars/{item}", "DELETE /services/{id}/env-vars/{item}",
	"GET /settings", "PATCH /settings",
}

type project struct {
	ID        string  `json:"id"`
	TeamID    string  `json:"team_id"`
	Name      string  `json:"name"`
	Slug      string  `json:"slug"`
	Icon      *string `json:"icon"`
	CreatedAt int64   `json:"created_at"`
}

type newProject struct {
	TeamID string `json:"team_id"`
	Name   string `json:"name"`
}

type editProject struct {
	Name string `json:"name"`
}

type environment struct {
	ID        string `json:"id"`
	ProjectID string `json:"project_id"`
	Name      string `json:"name"`
	Kind      string `json:"kind"`
	Locked    bool   `json:"locked"`
}

type source struct {
	Kind         string   `json:"kind"`
	ConnectionID *string  `json:"connection_id"`
	Repo         *string  `json:"repo"`
	Branch       *string  `json:"branch"`
	TagPattern   *string  `json:"tag_pattern"`
	RootDir      string   `json:"root_dir"`
	WatchPaths   []string `json:"watch_paths"`
}

type service struct {
	ID            string          `json:"id"`
	EnvironmentID string          `json:"environment_id"`
	ProjectID     string          `json:"project_id"`
	ServerID      string          `json:"server_id"`
	Kind          string          `json:"kind"`
	Name          string          `json:"name"`
	Slug          string          `json:"slug"`
	URL           *string         `json:"url"`
	Settings      json.RawMessage `json:"settings"`
	Source        *source         `json:"source"`
	DeletedAt     *int64          `json:"deleted_at"`
}

type newService struct {
	EnvironmentID string          `json:"environment_id"`
	ServerID      *string         `json:"server_id"`
	Kind          string          `json:"kind"`
	Name          string          `json:"name"`
	Source        *source         `json:"source"`
	Settings      json.RawMessage `json:"settings"`
}

type editService struct {
	Name     *string         `json:"name"`
	Source   *source         `json:"source"`
	Settings json.RawMessage `json:"settings"`
}

type moveService struct {
	ServerID string `json:"server_id"`
}

type envVar struct {
	ID        string  `json:"id"`
	Name      string  `json:"name"`
	Value     *string `json:"value"`
	Secret    bool    `json:"secret"`
	BuildTime bool    `json:"build_time"`
}

type newEnvVar struct {
	Name      string `json:"name"`
	Value     string `json:"value"`
	Secret    bool   `json:"secret"`
	BuildTime bool   `json:"build_time"`
}

type editEnvVar struct {
	Value     string `json:"value"`
	Secret    bool   `json:"secret"`
	BuildTime bool   `json:"build_time"`
}

type settingsAnswer struct {
	Values map[string]json.RawMessage `json:"values"`
}

type editSettings struct {
	Values map[string]json.RawMessage `json:"values"`
}
