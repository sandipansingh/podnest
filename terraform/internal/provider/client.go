package provider

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"
)

// client talks to one Podnest server with an API key.
type client struct {
	base, token, agent string
	http               *http.Client
}

func newClient(endpoint, token, version string) (*client, error) {
	address, err := url.Parse(strings.TrimRight(endpoint, "/"))
	if err != nil || (address.Scheme != "https" && address.Scheme != "http") || address.Host == "" {
		return nil, fmt.Errorf("the endpoint must be an address such as https://deploy.example.com, not %q", endpoint)
	}
	address.Path = strings.TrimSuffix(address.Path, "/api/v1") + "/api/v1"
	return &client{
		base:  address.String(),
		token: token,
		agent: "terraform-provider-podnest/" + version,
		http: &http.Client{
			Timeout: time.Minute,
			// A redirect could turn a change into a read and still look like success.
			CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		},
	}, nil
}

// apiError is what the server answers when it refuses.
type apiError struct {
	Status  int
	Code    string `json:"code"`
	Message string `json:"message"`
	Field   string `json:"field"`
}

func (e *apiError) Error() string {
	text := e.Message
	switch {
	case e.Code == "not_built_yet":
		text = "This Podnest server cannot do this yet. Update it, or remove this resource. " + e.Message
	case text == "":
		text = fmt.Sprintf("The server answered %d without saying why. Is the endpoint right?", e.Status)
	case e.Field != "":
		text += " (field " + e.Field + ")"
	}
	return text
}

func isNotFound(err error) bool {
	var refused *apiError
	// Only the server's own "not found": a wrong endpoint must not look like a deleted resource.
	return errors.As(err, &refused) && refused.Status == http.StatusNotFound && refused.Code == "not_found"
}

// do sends one request. `body` and `out` may be nil. Secrets are in bodies, so errors never
// repeat them.
func (c *client) do(ctx context.Context, method, path string, body, out any) error {
	var sent io.Reader
	if body != nil {
		encoded, err := json.Marshal(body)
		if err != nil {
			return err
		}
		sent = bytes.NewReader(encoded)
	}
	request, err := http.NewRequestWithContext(ctx, method, c.base+path, sent)
	if err != nil {
		return err
	}
	request.Header.Set("Authorization", "Bearer "+c.token)
	request.Header.Set("User-Agent", c.agent)
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	response, err := c.http.Do(request)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	answer, err := io.ReadAll(io.LimitReader(response.Body, 10<<20))
	if err != nil {
		return err
	}
	if response.StatusCode == http.StatusAccepted {
		var waiting struct {
			PlanID string `json:"plan_id"`
		}
		_ = json.Unmarshal(answer, &waiting)
		return fmt.Errorf("nothing was changed: a person has to approve plan %s in Podnest first", waiting.PlanID)
	}
	if response.StatusCode < 200 || response.StatusCode > 299 {
		var refused struct {
			Error apiError `json:"error"`
		}
		_ = json.Unmarshal(answer, &refused)
		refused.Error.Status = response.StatusCode
		return &refused.Error
	}
	if out == nil {
		return nil
	}
	if err := json.Unmarshal(answer, out); err != nil {
		return fmt.Errorf("the server's answer could not be read. Is the endpoint right? %w", err)
	}
	return nil
}

// change makes a change and returns the ID of what was changed.
func (c *client) change(ctx context.Context, method, path string, body any) (string, error) {
	var done struct {
		ID string `json:"id"`
	}
	err := c.do(ctx, method, path, body, &done)
	return done.ID, err
}

// find reads a list page by page until `match` is true.
func find[T any](ctx context.Context, c *client, path string, match func(T) bool) (*T, error) {
	after := ""
	for {
		var page struct {
			Items []T     `json:"items"`
			Next  *string `json:"next"`
		}
		next := path
		if after != "" {
			join := "?"
			if strings.Contains(path, "?") {
				join = "&"
			}
			next += join + "after=" + url.QueryEscape(after)
		}
		if err := c.do(ctx, http.MethodGet, next, nil, &page); err != nil {
			return nil, err
		}
		for _, item := range page.Items {
			if match(item) {
				return &item, nil
			}
		}
		if page.Next == nil || *page.Next == "" || *page.Next == after {
			return nil, nil
		}
		after = *page.Next
	}
}
