package provider

// A stand-in for a Podnest server, for the routes that are planned but not built yet, and so that
// these tests need no Rust. test/real.sh runs against the real server.

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"testing"
)

const testToken = "pn_test_token"

type object = map[string]any

type standIn struct {
	mu     sync.Mutex
	next   int
	rows   map[string]map[string]object // kind -> id -> row
	values object                       // settings
	// Every change made, such as "POST /projects".
	changes []string
	// The value of each env var, which the API never gives back when it is secret.
	secrets map[string]string
	server  *httptest.Server
}

func newStandIn(t *testing.T) *standIn {
	s := &standIn{
		rows:    map[string]map[string]object{"projects": {}, "environments": {}, "services": {}, "env-vars": {}},
		values:  object{},
		secrets: map[string]string{},
	}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /api/v1/projects", s.change(func(r *http.Request, body object) (object, int) {
		id := s.id("prj")
		s.rows["projects"][id] = object{
			"id": id, "team_id": body["team_id"], "name": body["name"],
			"slug": strings.ToLower(strings.ReplaceAll(body["name"].(string), " ", "-")),
			"icon": nil, "created_at": 1,
		}
		env := s.id("env")
		s.rows["environments"][env] = object{"id": env, "project_id": id, "name": "production", "kind": "production"}
		return object{"id": id}, 200
	}))
	mux.HandleFunc("GET /api/v1/environments", s.list("environments", "project_id"))
	mux.HandleFunc("GET /api/v1/projects/{id}", s.read("projects"))
	mux.HandleFunc("PATCH /api/v1/projects/{id}", s.patch("projects", "id"))
	mux.HandleFunc("DELETE /api/v1/projects/{id}", s.remove("projects", "id"))

	mux.HandleFunc("POST /api/v1/services", s.change(func(r *http.Request, body object) (object, int) {
		env, ok := s.rows["environments"][fmt.Sprint(body["environment_id"])]
		if !ok {
			return nil, 404
		}
		id := s.id("svc")
		server := body["server_id"]
		if server == nil {
			server = "srv_local"
		}
		// Like the real server: it answers with every setting, also the ones left at their default.
		settings := defaults()
		if given, ok := body["settings"].(object); ok {
			for k, v := range given {
				settings[k] = v
			}
		}
		s.rows["services"][id] = object{
			"id": id, "environment_id": env["id"], "project_id": env["project_id"], "server_id": server,
			"kind": body["kind"], "name": body["name"], "slug": strings.ToLower(body["name"].(string)),
			"url": nil, "settings": settings, "source": body["source"],
			"live_deploy_id": nil, "auto_deploy_paused_at": nil, "created_at": 1,
		}
		return object{"id": id}, 200
	}))
	mux.HandleFunc("GET /api/v1/services/{id}", s.read("services"))
	mux.HandleFunc("PATCH /api/v1/services/{id}", s.change(func(r *http.Request, body object) (object, int) {
		row, ok := s.rows["services"][r.PathValue("id")]
		if !ok {
			return nil, 404
		}
		for _, k := range []string{"name", "source"} {
			if body[k] != nil {
				row[k] = body[k]
			}
		}
		// Only the settings sent are changed, and null puts one back to its default.
		changed, _ := body["settings"].(object)
		for k, v := range changed {
			if v == nil {
				v = defaults()[k]
			}
			row["settings"].(object)[k] = v
		}
		return object{"id": row["id"]}, 200
	}))
	mux.HandleFunc("DELETE /api/v1/services/{id}", s.remove("services", "id"))
	mux.HandleFunc("POST /api/v1/services/{id}/move", s.patch("services", "id"))

	mux.HandleFunc("POST /api/v1/services/{id}/env-vars", s.change(func(r *http.Request, body object) (object, int) {
		id := s.id("var")
		secret := body["secret"] != false
		row := object{
			"id": id, "name": body["name"], "value": body["value"], "secret": secret,
			"build_time": body["build_time"] != false, "scope_type": "service", "scope_id": r.PathValue("id"),
		}
		s.secrets[id] = body["value"].(string)
		if secret {
			row["value"] = nil
		}
		s.rows["env-vars"][id] = row
		return object{"id": id}, 200
	}))
	mux.HandleFunc("GET /api/v1/services/{id}/env-vars/{item}", s.auth(func(w http.ResponseWriter, r *http.Request) {
		row, ok := s.rows["env-vars"][r.PathValue("item")]
		if !ok || row["scope_id"] != r.PathValue("id") {
			fail(w, 404, "not_found", "This env var does not exist.")
			return
		}
		reply(w, 200, row)
	}))
	mux.HandleFunc("PATCH /api/v1/services/{id}/env-vars/{item}", s.change(func(r *http.Request, body object) (object, int) {
		row, ok := s.rows["env-vars"][r.PathValue("item")]
		if !ok {
			return nil, 404
		}
		for _, k := range []string{"secret", "build_time"} {
			if v, ok := body[k]; ok && v != nil {
				row[k] = v
			}
		}
		if v, ok := body["value"].(string); ok {
			s.secrets[r.PathValue("item")] = v
		}
		row["value"] = s.secrets[r.PathValue("item")]
		if row["secret"] == true {
			row["value"] = nil
		}
		return object{"id": row["id"]}, 200
	}))
	mux.HandleFunc("DELETE /api/v1/services/{id}/env-vars/{item}", s.remove("env-vars", "item"))

	mux.HandleFunc("GET /api/v1/settings", s.auth(func(w http.ResponseWriter, _ *http.Request) {
		reply(w, 200, object{"dashboard_domain": nil, "apps_domain": nil, "values": s.values})
	}))
	mux.HandleFunc("PATCH /api/v1/settings", s.change(func(_ *http.Request, body object) (object, int) {
		for k, v := range body["values"].(object) {
			if v == nil {
				delete(s.values, k)
			} else {
				s.values[k] = v
			}
		}
		return object{}, 200
	}))

	s.server = httptest.NewServer(mux)
	t.Cleanup(s.server.Close)
	return s
}

func defaults() object {
	return object{"port": nil, "memory_mb": float64(512), "health_path": "/"}
}

func (s *standIn) id(prefix string) string {
	s.next++
	return fmt.Sprintf("%s_%04d", prefix, s.next)
}

func (s *standIn) auth(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+testToken {
			fail(w, 401, "signed_out", "Sign in first.")
			return
		}
		s.mu.Lock()
		defer s.mu.Unlock()
		next(w, r)
	}
}

func (s *standIn) change(apply func(*http.Request, object) (object, int)) http.HandlerFunc {
	return s.auth(func(w http.ResponseWriter, r *http.Request) {
		body := object{}
		if r.ContentLength > 0 {
			if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
				fail(w, 400, "invalid", "The request is not valid JSON.")
				return
			}
		}
		answer, status := apply(r, body)
		if status != 200 {
			fail(w, status, "not_found", "It does not exist.")
			return
		}
		s.changes = append(s.changes, r.Method+" "+strings.TrimPrefix(r.URL.Path, "/api/v1"))
		answer["audit_event_id"] = "aud_1"
		reply(w, 200, answer)
	})
}

func (s *standIn) read(kind string) http.HandlerFunc {
	return s.auth(func(w http.ResponseWriter, r *http.Request) {
		row, ok := s.rows[kind][r.PathValue("id")]
		if !ok {
			fail(w, 404, "not_found", "It does not exist.")
			return
		}
		reply(w, 200, row)
	})
}

// list gives two items a page, so that paging is tested.
func (s *standIn) list(kind, filter string) http.HandlerFunc {
	return s.auth(func(w http.ResponseWriter, r *http.Request) {
		ids := []string{}
		for id, row := range s.rows[kind] {
			if id > r.URL.Query().Get("after") && (r.URL.Query().Get(filter) == "" || row[filter] == r.URL.Query().Get(filter)) {
				ids = append(ids, id)
			}
		}
		slices.Sort(ids)
		var next any
		if len(ids) > 2 {
			ids, next = ids[:2], ids[1]
		}
		items := []object{}
		for _, id := range ids {
			items = append(items, s.rows[kind][id])
		}
		reply(w, 200, object{"items": items, "next": next})
	})
}

func (s *standIn) patch(kind, param string) http.HandlerFunc {
	return s.change(func(r *http.Request, body object) (object, int) {
		row, ok := s.rows[kind][r.PathValue(param)]
		if !ok {
			return nil, 404
		}
		for k, v := range body {
			if v != nil {
				row[k] = v
			}
		}
		return object{"id": row["id"]}, 200
	})
}

func (s *standIn) remove(kind, param string) http.HandlerFunc {
	return s.change(func(r *http.Request, _ object) (object, int) {
		id := r.PathValue(param)
		if _, ok := s.rows[kind][id]; !ok {
			return nil, 404
		}
		delete(s.rows[kind], id)
		return object{"id": id}, 200
	})
}

func reply(w http.ResponseWriter, status int, body any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}

func fail(w http.ResponseWriter, status int, code, message string) {
	reply(w, status, object{"error": object{"code": code, "message": message, "field": nil}})
}
