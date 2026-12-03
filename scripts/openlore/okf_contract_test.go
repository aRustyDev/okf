// Copied into a temporary OpenLore checkout by ../test-openlore-contract.sh.
// Exercises OKF against OpenLore's actual authenticated docstore handler.
package openlore

import (
	"bufio"
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/aakarim/go-openlore/internal/config"
)

func TestOKFDocstoreContract(t *testing.T) {
	binary := os.Getenv("OKF_TEST_BINARY")
	if binary == "" {
		t.Fatal("OKF_TEST_BINARY is required")
	}
	s := newTokenTestServer(t, true, "allow")
	s.auth.Roles["bob"] = config.RoleSpec{}
	s.auth.Identities = append(s.auth.Identities, config.AuthIdentity{Name: "bob", Roles: []string{"bob"}})
	var err error
	s.docstore, err = OpenDocstore(s.config.DataDir)
	if err != nil {
		t.Fatal(err)
	}
	const prefix = "/api/docstore/"
	mux := http.NewServeMux()
	mux.Handle(prefix, s.docstoreHandler(prefix))
	mcpServer := NewMCPServer(s.merge, withMCPShellFactory(s.shellForContext))
	api := NewMCPHTTPAPI(mcpServer, s.shellForContext)
	mux.Handle("/api/shell", api.Handler("/api"))
	server := httptest.NewServer(s.authMiddleware(mux, true))
	defer server.Close()
	alice := mint(t, s, "alice", ScopeFull)
	bob := mint(t, s, "bob", ScopeFull)
	source := t.TempDir()
	document := []byte("---\ntype: Table\ntitle: Server concept\n---\n\nhello upstream\n")
	if err := os.WriteFile(filepath.Join(source, "a.md"), document, 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(source, "private.md"), []byte("not shared"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(filepath.Join(source, "nested"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(source, "nested", "secret.md"), []byte("nested secret"), 0600); err != nil {
		t.Fatal(err)
	}
	store := "git/github.com/team/repo"
	run := func(token string, args ...string) ([]byte, error) {
		t.Helper()
		cmd := exec.Command(binary, args...)
		cmd.Env = append(os.Environ(), "OKF_OPENLORE_TOKEN="+token)
		return cmd.CombinedOutput()
	}
	common := []string{"--server", server.URL, "--store", store}
	push := append([]string{"lore", "push"}, common...)
	push = append(push, "--source", source, "--dry-run")
	if out, err := run(alice, push...); err != nil {
		t.Fatalf("dry-run: %s: %v", out, err)
	}
	push = push[:len(push)-1]
	if out, err := run(alice, push...); err != nil {
		t.Fatalf("push: %s: %v", out, err)
	}
	pull := append([]string{"lore", "pull"}, common...)
	out, err := run(alice, pull...)
	if err != nil {
		t.Fatalf("pull: %s: %v", out, err)
	}
	var report struct {
		Identity string `json:"identity"`
		Snapshot string `json:"snapshot"`
		Data     struct {
			Files []struct {
				Path string `json:"path"`
			} `json:"files"`
		} `json:"data"`
	}
	if err := json.Unmarshal(out, &report); err != nil {
		t.Fatal(err)
	}
	if report.Identity != "alice" || len(report.Snapshot) != 64 || len(report.Data.Files) != 3 || report.Data.Files[0].Path != "a.md" {
		t.Fatalf("unexpected report: %+v", report)
	}
	graph := append(append([]string{}, pull...), "--graph")
	if out, err := run(alice, graph...); err != nil || !strings.Contains(string(out), "Server concept") {
		t.Fatalf("graph: %s: %v", out, err)
	}
	file := append(append([]string{}, pull...), "--file", "a.md")
	if out, err := run(alice, file...); err != nil || string(out) != string(document) {
		t.Fatalf("file: %s: %v", out, err)
	}
	if out, err := run(bob, pull...); err == nil || strings.Contains(string(out), "hello upstream") {
		t.Fatalf("unauthorized pull succeeded: %s", out)
	}
	s.auth.Docsets["shared"] = config.DocsetSpec{
		Paths:      []config.PathMapping{{Source: "/shared", Display: "/shared"}},
		Projection: &config.ProjectionSpec{Store: store, Include: []string{"a.md", "nested/**"}},
		Access:     config.DocsetAccess{Allow: map[string]string{"bob": "ro"}},
	}
	s.auth.Docsets["nested-secret"] = config.DocsetSpec{
		Paths:  []config.PathMapping{{Source: "/shared/nested", Display: "/shared/nested"}},
		Access: config.DocsetAccess{Allow: map[string]string{"alice": "ro"}},
	}
	if err := s.mountProjections(); err != nil {
		t.Fatal(err)
	}
	filtered, err := run(bob, pull...)
	if err != nil {
		t.Fatalf("authorized filtered pull: %s: %v", filtered, err)
	}
	var scoped struct {
		Data struct {
			Files []struct {
				Path string `json:"path"`
			} `json:"files"`
		} `json:"data"`
	}
	if err := json.Unmarshal(filtered, &scoped); err != nil {
		t.Fatal(err)
	}
	if len(scoped.Data.Files) != 1 || scoped.Data.Files[0].Path != "a.md" || strings.Contains(string(filtered), "private.md") || strings.Contains(string(filtered), "secret.md") {
		t.Fatalf("filter leaked files: %s", filtered)
	}

	// The store owner sees the full raw store but must not inherit Bob's
	// projected-docset grant. Bob can graph only his permitted projection.
	manifest := filepath.Join(t.TempDir(), "lore.json")
	localAuth, err := json.Marshal(s.auth)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(manifest, localAuth, 0600); err != nil {
		t.Fatal(err)
	}
	remoteGraph := []string{"--lore", manifest, "--lore-server", server.URL, "graph", "/shared"}
	visible, err := run(bob, remoteGraph...)
	if err != nil || !strings.Contains(string(visible), "Server concept") || strings.Contains(string(visible), "secret.md") || strings.Contains(string(visible), "private.md") {
		t.Fatalf("scoped graph: %s: %v", visible, err)
	}
	remoteSearch := []string{"--lore", manifest, "--lore-server", server.URL, "search", "/shared", "--text", "hello upstream"}
	if out, err := run(bob, remoteSearch...); err != nil || !strings.Contains(string(out), "a.md") || strings.Contains(string(out), "secret.md") {
		t.Fatalf("scoped search: %s: %v", out, err)
	}
	var ranked [][]string
	if extensions := os.Getenv("OKF_TEST_EXTENSIONS"); extensions != "" {
		ranked = append(ranked, []string{"--lore", manifest, "--lore-server", server.URL, "search", "/shared", "--fts", "hello", "--extensions-dir", extensions})
		if model := os.Getenv("OKF_TEST_MODEL_DIR"); model != "" {
			ranked = append(ranked, []string{"--lore", manifest, "--lore-server", server.URL, "search", "/shared", "--semantic", "hello upstream", "--extensions-dir", extensions, "--model-dir", model})
		}
	}
	for _, args := range ranked {
		out, err := run(bob, args...)
		if err != nil || !strings.Contains(string(out), "a.md") || strings.Contains(string(out), "secret.md") || strings.Contains(string(out), "private.md") {
			t.Fatalf("scoped ranked search: %s: %v", out, err)
		}
	}
	if out, err := run(alice, remoteGraph...); err == nil {
		t.Fatalf("store owner bypassed docset grant: %s", out)
	}
	// A long-running local browser must never serve its earlier captured pages
	// once the remote projection grant is revoked.
	serve := exec.Command(binary, "--lore", manifest, "--lore-server", server.URL, "serve", "/shared", "--port", "0")
	serve.Env = append(os.Environ(), "OKF_OPENLORE_TOKEN="+bob)
	stdout, err := serve.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	var stderr bytes.Buffer
	serve.Stderr = &stderr
	if err := serve.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() { _ = serve.Process.Kill(); _ = serve.Wait() }()
	line, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil {
		t.Fatalf("browser startup: %v %s", err, stderr.String())
	}
	location, err := url.Parse(strings.TrimSpace(line))
	if err != nil || location.Fragment == "" {
		t.Fatalf("invalid browser address: %q (%v)", line, err)
	}
	browserToken := location.Fragment
	location.Fragment = ""
	client := &http.Client{Timeout: 90 * time.Second}
	request := func(endpoint string) (int, string) {
		t.Helper()
		req, err := http.NewRequest("GET", location.String()+endpoint, nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Authorization", "Bearer "+browserToken)
		resp, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		body, err := io.ReadAll(resp.Body)
		if err != nil {
			t.Fatal(err)
		}
		return resp.StatusCode, string(body)
	}
	get := func(path string) (int, string) { return request("api/v1/read?path=" + url.QueryEscape(path)) }
	if code, body := get("lore:/shared/a.md"); code != 200 || !strings.Contains(body, "hello upstream") {
		t.Fatalf("browser read: %d %s", code, body)
	}
	if code, body := get("lore:/shared/nested/secret.md"); code != 404 || strings.Contains(body, "nested secret") {
		t.Fatalf("nested leak: %d %s", code, body)
	}
	delete(s.auth.Docsets, "shared")
	if code, body := get("lore:/shared/a.md"); code != 503 || strings.Contains(body, "hello upstream") {
		t.Fatalf("revoked browser returned content: %d %s", code, body)
	}
	for _, endpoint := range []string{"api/v1/graph", "api/v1/catalog", "api/v1/search?text=hello", "api/v1/backlinks?path=" + url.QueryEscape("lore:/shared/a.md")} {
		if code, body := request(endpoint); code != 503 || strings.Contains(body, "hello upstream") || strings.Contains(body, "a.md") {
			t.Fatalf("revoked %s leaked data: %d %s", endpoint, code, body)
		}
	}
	for _, args := range ranked {
		out, err := run(bob, args...)
		if err == nil || strings.Contains(string(out), "a.md") || strings.Contains(string(out), "hello upstream") {
			t.Fatalf("revoked ranked search leaked content: %s", out)
		}
	}
	if out, err := run(bob, remoteGraph...); err == nil {
		t.Fatalf("revoked projection remained accessible: %s", out)
	}
}
