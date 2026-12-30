package provider

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func answering(t *testing.T, status int, body string) *client {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(status)
		_, _ = w.Write([]byte(body))
	}))
	t.Cleanup(server.Close)
	c, err := newClient(server.URL, "key", "test")
	if err != nil {
		t.Fatal(err)
	}
	return c
}

func TestErrorsSayWhatTheServerSaid(t *testing.T) {
	cases := []struct {
		status     int
		body, want string
	}{
		{400, `{"error":{"code":"invalid","message":"Too short.","field":"name"}}`, "Too short. (field name)"},
		{403, `{"error":{"code":"forbidden","message":"You need the permission projects.create."}}`, "projects.create"},
		{501, `{"error":{"code":"not_built_yet","message":"Planned."}}`, "cannot do this yet"},
		{502, `<html>bad gateway</html>`, "502"},
		{302, ``, "302"},
	}
	for _, c := range cases {
		err := answering(t, c.status, c.body).do(context.Background(), "GET", "/projects/x", nil, nil)
		if err == nil || !strings.Contains(err.Error(), c.want) {
			t.Errorf("%d: got %v, want it to contain %q", c.status, err, c.want)
		}
	}
}

func TestAChangeThatWaitsForApprovalIsNotReportedAsDone(t *testing.T) {
	c := answering(t, 202, `{"plan_id":"plan_1","change":{"before":null,"after":null,"warnings":[]}}`)
	_, err := c.change(context.Background(), "DELETE", "/projects/x", nil)
	if err == nil || !strings.Contains(err.Error(), "plan_1") {
		t.Fatalf("got %v", err)
	}
}

func TestEndpoint(t *testing.T) {
	for given, want := range map[string]string{
		"https://deploy.example.com":         "https://deploy.example.com/api/v1",
		"https://deploy.example.com/":        "https://deploy.example.com/api/v1",
		"https://deploy.example.com/api/v1/": "https://deploy.example.com/api/v1",
		"http://127.0.0.1:3000":              "http://127.0.0.1:3000/api/v1",
	} {
		c, err := newClient(given, "key", "test")
		if err != nil || c.base != want {
			t.Errorf("%s: got %v %v, want %s", given, c, err, want)
		}
	}
	for _, wrong := range []string{"", "deploy.example.com", "ftp://deploy.example.com"} {
		if _, err := newClient(wrong, "key", "test"); err == nil {
			t.Errorf("%q was accepted", wrong)
		}
	}
}
