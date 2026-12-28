package hanzomcp

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync"
	"testing"
)

func TestInitAndClose(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	h.Close()
}

func TestDoubleClose(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	h.Close()
	h.Close() // should not panic
}

func TestVersion(t *testing.T) {
	v, err := Version()
	if err != nil {
		t.Fatalf("Version failed: %v", err)
	}
	if v["name"] != "hanzo-mcp" {
		t.Errorf("expected name=hanzo-mcp, got %v", v["name"])
	}
}

func TestListTools(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	tools, err := h.ListTools()
	if err != nil {
		t.Fatalf("ListTools failed: %v", err)
	}

	if len(tools) != 22 {
		t.Errorf("expected 22 canonical tools, got %d", len(tools))
	}

	// Check canonical HIP-0300 22-tool surface
	names := make(map[string]bool)
	for _, tool := range tools {
		names[tool.Name] = true
	}

	canonical := []string{
		"fs", "shell", "repl", "code", "git", "fetch", "workspace",
		"browser", "computer", "ui", "kai", "think", "plan", "memory",
		"tasks", "tracker", "coding", "research", "rsi", "skills", "zoo", "hanzo",
	}
	for _, name := range canonical {
		if !names[name] {
			t.Errorf("missing canonical tool: %s", name)
		}
	}
}

func TestCallToolThink(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	result, err := h.CallTool("think", map[string]any{
		"action":  "think",
		"thought": "Go cgo FFI test",
	})
	if err != nil {
		t.Fatalf("CallTool failed: %v", err)
	}
	if !result.Success {
		t.Errorf("expected success, got error: %s", result.Error)
	}
}

func TestCallToolFsHelp(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	result, err := h.CallTool("fs", map[string]any{
		"action": "help",
	})
	if err != nil {
		t.Fatalf("CallTool failed: %v", err)
	}
	if !result.Success {
		t.Errorf("expected success, got error: %s", result.Error)
	}
}

func TestCallToolExec(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	result, err := h.CallTool("exec", map[string]any{
		"action":  "exec",
		"command": "echo hello-from-go",
	})
	if err != nil {
		t.Fatalf("CallTool failed: %v", err)
	}
	if !result.Success {
		t.Errorf("expected success, got error: %s", result.Error)
	}

	// Check output contains our string
	var content map[string]any
	if err := json.Unmarshal(result.Content, &content); err == nil {
		if stdout, ok := content["stdout"].(string); ok {
			if stdout == "" {
				t.Error("expected stdout to contain output")
			}
		}
	}
}

func TestCallToolUnknown(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	result, err := h.CallTool("nonexistent_tool", map[string]any{})
	if err != nil {
		t.Fatalf("CallTool should not error for unknown tool: %v", err)
	}
	if result.Success {
		t.Error("expected failure for unknown tool")
	}
}

func TestCallToolRaw(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	raw, err := h.CallToolRaw("think", []byte(`{"action":"think","thought":"raw test"}`))
	if err != nil {
		t.Fatalf("CallToolRaw failed: %v", err)
	}

	var result ToolResult
	if err := json.Unmarshal(raw, &result); err != nil {
		t.Fatalf("invalid JSON: %v", err)
	}
	if !result.Success {
		t.Errorf("expected success: %s", result.Error)
	}
}

func TestCallToolClosedHandle(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	h.Close()

	_, err = h.CallTool("think", map[string]any{"action": "help"})
	if err == nil {
		t.Error("expected error for closed handle")
	}
}

func TestConcurrentCalls(t *testing.T) {
	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	const n = 20
	errs := make(chan error, n)

	for i := 0; i < n; i++ {
		go func(i int) {
			result, err := h.CallTool("think", map[string]any{
				"action":  "think",
				"thought": "concurrent test",
			})
			if err != nil {
				errs <- err
				return
			}
			if !result.Success {
				errs <- fmt.Errorf("call %d failed: %s", i, result.Error)
				return
			}
			errs <- nil
		}(i)
	}

	for i := 0; i < n; i++ {
		if err := <-errs; err != nil {
			t.Errorf("concurrent call failed: %v", err)
		}
	}
}

func TestZooLineageAndModelWriteActions(t *testing.T) {
	type recordedReq struct {
		Method  string
		URL     string
		Headers http.Header
		Body    map[string]any
	}
	var mu sync.Mutex
	var reqs []recordedReq

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		raw, _ := io.ReadAll(r.Body)
		var body map[string]any
		if len(raw) > 0 {
			_ = json.Unmarshal(raw, &body)
		}
		mu.Lock()
		reqs = append(reqs, recordedReq{
			Method:  r.Method,
			URL:     r.URL.RequestURI(),
			Headers: r.Header.Clone(),
			Body:    body,
		})
		mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"method": r.Method,
			"url":    r.URL.RequestURI(),
			"body":   body,
		})
	}))
	defer srv.Close()

	unsetEnv := func(k string) {
		t.Setenv(k, "")
		_ = os.Unsetenv(k)
	}
	t.Setenv("HANZO_API_URL", srv.URL)
	t.Setenv("HANZO_API_KEY", "sk-go-zoo-test")
	unsetEnv("HANZO_API_KEY_FILE")
	unsetEnv("HANZO_ORG")

	h, err := Init(nil)
	if err != nil {
		t.Fatalf("Init failed: %v", err)
	}
	defer h.Close()

	// Verify single canonical zoo tool in 22-tool surface with 29 actions.
	tools, err := h.ListTools()
	if err != nil {
		t.Fatalf("ListTools failed: %v", err)
	}
	if len(tools) != 22 {
		t.Fatalf("expected 22 canonical tools, got %d", len(tools))
	}
	zooCount := 0
	for _, td := range tools {
		if td.Name == "zoo" {
			zooCount++
			var schema struct {
				Properties struct {
					Action struct {
						Enum []string `json:"enum"`
					} `json:"action"`
				} `json:"properties"`
			}
			if err := json.Unmarshal(td.InputSchema, &schema); err != nil {
				t.Fatalf("unmarshal zoo schema: %v", err)
			}
			if len(schema.Properties.Action.Enum) != 29 {
				t.Fatalf("expected 29 zoo actions, got %d", len(schema.Properties.Action.Enum))
			}
		}
	}
	if zooCount != 1 {
		t.Fatalf("expected exactly 1 zoo tool, got %d", zooCount)
	}

	callZoo := func(params map[string]any) map[string]any {
		t.Helper()
		res, err := h.CallTool("zoo", params)
		if err != nil {
			t.Fatalf("CallTool(zoo, %v) err: %v", params["action"], err)
		}
		var env map[string]any
		if err := json.Unmarshal(res.Content, &env); err != nil {
			t.Fatalf("unmarshal envelope: %v", err)
		}
		return env
	}

	// 1. specimen with URL-encoded ID + org + include_private
	env := callZoo(map[string]any{
		"action":          "specimen",
		"id":              "zen7-35b-a3b:bf16+v1",
		"org":             "hanzo",
		"include_private": true,
	})
	if env["ok"] != true {
		t.Fatalf("specimen failed: %v", env)
	}

	// 2. specimen_ancestors
	env = callZoo(map[string]any{
		"action":          "specimen_ancestors",
		"id":              "zen7-35b-a3b:bf16+v1",
		"org":             "hanzo",
		"include_private": true,
	})
	if env["ok"] != true {
		t.Fatalf("specimen_ancestors failed: %v", env)
	}

	// 3. specimen_descendants with valid relation filter
	env = callZoo(map[string]any{
		"action":          "specimen_descendants",
		"id":              "zen7-35b-a3b:bf16+v1",
		"relation":        "quantized",
		"org":             "hanzo",
		"include_private": true,
	})
	if env["ok"] != true {
		t.Fatalf("specimen_descendants failed: %v", env)
	}

	// 4. generations & generation (both top-level and family-scoped)
	if env = callZoo(map[string]any{"action": "generations", "org": "hanzo"}); env["ok"] != true {
		t.Fatalf("generations failed: %v", env)
	}
	if env = callZoo(map[string]any{"action": "generation", "generation": "zen7", "org": "hanzo"}); env["ok"] != true {
		t.Fatalf("generation failed: %v", env)
	}

	// 5. update_model
	env = callZoo(map[string]any{
		"action":        "update_model",
		"id":            "zen7-35b-a3b",
		"org":           "hanzo",
		"status":        "in_gate",
		"owner":         "zen-release-bot",
		"eta":           "2026-12-28",
		"blockers":      []string{},
		"active_job_id": "gpu-job-1",
		"notes":         "gating",
	})
	if env["ok"] != true {
		t.Fatalf("update_model failed: %v", env)
	}

	// 6. update_gate
	env = callZoo(map[string]any{
		"action":            "update_gate",
		"id":                "zen7-35b-a3b",
		"org":               "hanzo",
		"format":            "bf16",
		"gate_binary":       "one-gate",
		"checkpoint_sha256": "sha256:bf1601",
		"gates": []map[string]any{
			{"gate": "g7", "status": "PASS", "receipt_ref": "sha256:rcpt-g7"},
		},
	})
	if env["ok"] != true {
		t.Fatalf("update_gate failed: %v", env)
	}

	// Verify recorded HTTP calls
	mu.Lock()
	wantURLs := []string{
		"/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1?org=hanzo&include_private=true",
		"/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1/ancestors?org=hanzo&include_private=true",
		"/v1/zoo/specimens/zen7-35b-a3b%3Abf16%2Bv1/descendants?relation=quantized&org=hanzo&include_private=true",
		"/v1/zoo/generations?org=hanzo",
		"/v1/zoo/generations/zen7?org=hanzo",
		"/v1/zoo/models/zen7-35b-a3b/status",
		"/v1/zoo/models/zen7-35b-a3b/gates",
	}
	if len(reqs) != len(wantURLs) {
		mu.Unlock()
		t.Fatalf("recorded %d requests, want %d", len(reqs), len(wantURLs))
	}
	for i, want := range wantURLs {
		if reqs[i].URL != want {
			t.Errorf("req[%d].URL = %q, want %q", i, reqs[i].URL, want)
		}
		if got := reqs[i].Headers.Get("X-Org-Id"); got != "hanzo" {
			t.Errorf("req[%d] X-Org-Id = %q, want hanzo", i, got)
		}
	}
	if reqs[5].Method != http.MethodPost || reqs[6].Method != http.MethodPost {
		t.Errorf("expected POST for update_model/update_gate, got %s/%s", reqs[5].Method, reqs[6].Method)
	}
	if _, hasCert := reqs[6].Body["certified"]; hasCert {
		t.Errorf("update_gate body must never contain certified")
	}
	countBeforeReject := len(reqs)
	mu.Unlock()

	// Invalid relation & certified rejection must fail locally before HTTP
	for _, bad := range []map[string]any{
		{"action": "specimen_descendants", "id": "zen7-35b-a3b", "relation": "bogus"},
		{"action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "certified": true, "gates": []map[string]any{{"gate": "G1", "status": "pass"}}},
	} {
		badEnv := callZoo(bad)
		errObj, _ := badEnv["error"].(map[string]any)
		if badEnv["ok"] != false || errObj["code"] != "INVALID_ARGS" {
			t.Fatalf("expected INVALID_ARGS for %v, got %v", bad, badEnv)
		}
	}

	// Fail-closed auth when credentials are unavailable
	unsetEnv("HANZO_API_KEY")
	unsetEnv("HANZO_TOKEN")
	unsetEnv("HANZO_USER_KEY")
	unsetEnv("API_KEY")
	unsetEnv("API_TOKEN")
	t.Setenv("HANZO_API_KEY_FILE", filepath.Join(t.TempDir(), "missing.key"))
	for _, denied := range []map[string]any{
		{"action": "specimen", "id": "zen7-35b-a3b", "include_private": true},
		{"action": "update_model", "id": "zen7-35b-a3b", "status": "in_gate"},
		{"action": "update_gate", "id": "zen7-35b-a3b", "format": "bf16", "gates": []map[string]any{{"gate": "G1", "status": "pass"}}},
	} {
		deniedEnv := callZoo(denied)
		errObj, _ := deniedEnv["error"].(map[string]any)
		if deniedEnv["ok"] != false || errObj["code"] != "NO_API_KEY" {
			t.Fatalf("expected NO_API_KEY for %v, got %v", denied, deniedEnv)
		}
	}

	mu.Lock()
	if len(reqs) != countBeforeReject {
		t.Errorf("expected zero extra HTTP calls on local validation/auth failures, got %d", len(reqs)-countBeforeReject)
	}
	mu.Unlock()
}
