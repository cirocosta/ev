package kube

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

const childID = "0123456789abcdef0123456789abcdef"

func TestKubectlHelper(_ *testing.T) {
	if os.Getenv("KUBE_HELPER") != "1" {
		return
	}
	args := os.Args
	for len(args) > 0 && args[0] != "--" {
		args = args[1:]
	}
	args = args[1:]
	f, _ := os.OpenFile(os.Getenv("KUBE_LOG"), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	_, _ = fmt.Fprintln(f, strings.Join(args, " "))
	_ = f.Close()
	if len(args) < 7 || args[0] != "--context" || args[2] != "--namespace" ||
		args[4] != "--request-timeout=15s" {
		os.Exit(9)
	}
	args = args[5:]
	if args[0] == "port-forward" {
		if os.Getenv("KUBE_FORWARD_FAIL") == "1" {
			fmt.Fprintln(os.Stderr, "cannot forward")
			os.Exit(1)
		}
		fmt.Println("Forwarding from 127.0.0.1:32123 -> 8080")
		time.Sleep(time.Hour)
		os.Exit(0)
	}
	var state map[string]object
	b, _ := os.ReadFile(os.Getenv("KUBE_STATE"))
	_ = json.Unmarshal(b, &state)
	switch args[0] {
	case "get":
		kind := args[1]
		if alias := map[string]string{"pods": "pod", "persistentvolumeclaims": "pvc", "secrets": "secret"}[kind]; alias != "" {
			kind = alias
		}
		if o := state[kind]; o != nil {
			o["metadata"].(map[string]any)["uid"] = "test-uid-" + kind
			_ = json.NewEncoder(os.Stdout).Encode(o)
		}
	case "delete":
		var options object
		_ = json.NewDecoder(os.Stdin).Decode(&options)
		if len(args) != 5 || args[1] != "--raw" || args[3] != "-f" || args[4] != "-" {
			os.Exit(10)
		}
		resource := strings.TrimPrefix(args[2], "/api/v1/namespaces/workers/")
		parts := strings.Split(resource, "/")
		if len(parts) != 2 || parts[1] != name(childID) {
			os.Exit(10)
		}
		kind := map[string]string{"pods": "pod", "persistentvolumeclaims": "pvc", "secrets": "secret"}[parts[0]]
		preconditions, _ := asMap(options["preconditions"])
		if kind == "" || preconditions["uid"] != "test-uid-"+kind ||
			options["kind"] != "DeleteOptions" ||
			options["apiVersion"] != "v1" ||
			options["propagationPolicy"] != "Background" {
			os.Exit(10)
		}
	case "create":
		var o object
		_ = json.NewDecoder(os.Stdin).Decode(&o)
		kind := map[string]string{"Pod": "pod", "Secret": "secret", "PersistentVolumeClaim": "pvc"}[o["kind"].(string)]
		if state[kind] != nil {
			os.Exit(1)
		}
		if kind == "pod" {
			o["status"] = object{"phase": "Running"}
		}
		state[kind] = o
		b, _ = json.Marshal(state)
		_ = os.WriteFile(os.Getenv("KUBE_STATE"), b, 0o600)
		if os.Getenv("KUBE_CREATE_RACE") == "1" {
			fmt.Fprintln(os.Stderr, "AlreadyExists")
			os.Exit(1)
		}
	}
	os.Exit(0)
}

func fixture(t *testing.T) (*Cluster, string, string) {
	t.Helper()
	dir := t.TempDir()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	script := "#!/bin/sh\nexec '" + exe + "' -test.run=^TestKubectlHelper$ -- \"$@\"\n"
	if err = os.WriteFile(filepath.Join(dir, "kubectl"), []byte(script), 0o700); err != nil {
		t.Fatal(err)
	}
	state := filepath.Join(dir, "state")
	log := filepath.Join(dir, "log")
	_ = os.WriteFile(state, []byte("{}"), 0o600)
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("KUBE_HELPER", "1")
	t.Setenv("GORACE", "atexit_sleep_ms=0")
	t.Setenv("KUBE_STATE", state)
	t.Setenv("KUBE_LOG", log)
	c, err := New(
		Config{
			Context:   "test-context",
			Namespace: "workers",
			Image:     "worker:v1",
			Key:       []byte(strings.Repeat("k", 32)),
			Model:     "model",
			Effort:    "low",
			Window:    100,
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	return c, state, log
}

func saveState(t *testing.T, path string, state map[string]object) {
	t.Helper()
	b, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(path, b, 0o600); err != nil {
		t.Fatal(err)
	}
}

func TestValidation(t *testing.T) {
	if _, err := New(Config{}); err == nil {
		t.Fatal("accepted empty config")
	}
	c, _, _ := fixture(t)
	if c.Name() != "kubernetes/test-context/workers" {
		t.Fatal(c.Name())
	}
	if _, err := c.Connect(context.Background(), "short", true); err == nil {
		t.Fatal("accepted short ID")
	}
}

func TestCreateConnectClose(t *testing.T) {
	c, state, log := fixture(t)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	conn, err := c.Connect(ctx, childID, true)
	if err != nil {
		t.Fatal(err)
	}
	if conn.URL != "http://127.0.0.1:32123" || conn.Token != c.token(childID) {
		t.Fatal(conn)
	}
	conn.Close()
	conn.Close()
	b, _ := os.ReadFile(state)
	if !strings.Contains(string(b), "PersistentVolumeClaim") {
		t.Fatal("lost retained resources")
	}
	b, _ = os.ReadFile(log)
	if strings.Contains(string(b), "delete") ||
		!strings.Contains(string(b), "--address=127.0.0.1") {
		t.Fatal(string(b))
	}
}

func TestLookupDoesNotCreate(t *testing.T) {
	c, _, log := fixture(t)
	if _, err := c.Connect(context.Background(), childID, false); err == nil {
		t.Fatal("missing worker accepted")
	}
	b, _ := os.ReadFile(log)
	if strings.Contains(string(b), "create") {
		t.Fatal(string(b))
	}
}

func TestForeignOwnership(t *testing.T) {
	c, state, log := fixture(t)
	m := c.manifests(childID)
	m["secret"]["metadata"].(map[string]any)["labels"].(map[string]any)[ownerLabel] = "foreign"
	saveState(t, state, m)
	if err := c.Delete(context.Background(), childID); err == nil {
		t.Fatal("deleted foreign secret")
	}
	if _, err := c.Connect(context.Background(), childID, true); err == nil {
		t.Fatal("accepted foreign secret")
	}
	b, _ := os.ReadFile(log)
	if strings.Contains(string(b), "delete") || strings.Contains(string(b), "create") {
		t.Fatal(string(b))
	}
}

func TestMissingPVCRefused(t *testing.T) {
	c, state, _ := fixture(t)
	saveState(t, state, map[string]object{"pod": c.manifests(childID)["pod"]})
	if _, err := c.Connect(
		context.Background(),
		childID,
		true,
	); err == nil ||
		!strings.Contains(err.Error(), "PVC is missing") {
		t.Fatal(err)
	}
}

func TestManifestBoundaries(t *testing.T) {
	c, _, _ := fixture(t)
	m := c.manifests(childID)
	pod := m["pod"]
	spec := pod["spec"].(map[string]any)
	if spec["automountServiceAccountToken"] != false || spec["restartPolicy"] != "Never" {
		t.Fatal(spec)
	}
	b, _ := json.Marshal(m)
	s := string(b)
	for _, required := range []string{"RuntimeDefault", "allowPrivilegeEscalation", "ReadWriteOnce", "1Gi", "/data/no-codex", "/run/ev", "512Mi", "100m", "288"} {
		if !strings.Contains(s, required) {
			t.Fatal(required)
		}
	}
	for _, forbidden := range []string{"hostPath", "kubeconfig", string(c.config.Key)} {
		if strings.Contains(s, forbidden) {
			t.Fatal(forbidden)
		}
	}
	if c.token(childID) == c.token(strings.Repeat("a", 32)) {
		t.Fatal("tokens not child specific")
	}
}

func TestForwardFailureAndCancellation(t *testing.T) {
	c, _, _ := fixture(t)
	t.Setenv("KUBE_FORWARD_FAIL", "1")
	if _, err := c.forward(context.Background(), childID); err == nil {
		t.Fatal("accepted failed forward")
	}
	t.Setenv("KUBE_FORWARD_FAIL", "0")
	ctx, cancel := context.WithCancel(context.Background())
	conn, err := c.forward(ctx, childID)
	if err != nil {
		t.Fatal(err)
	}
	cancel()
	select {
	case <-conn.done:
	case <-time.After(5 * time.Second):
		t.Fatal("forward not reaped")
	}
	conn.Close()
}

func TestTerminalPod(t *testing.T) {
	c, state, _ := fixture(t)
	m := c.manifests(childID)
	m["pod"]["status"] = object{"phase": "Failed", "message": "worker failed"}
	saveState(t, state, m)
	if _, err := c.Connect(
		context.Background(),
		childID,
		false,
	); err == nil ||
		!strings.Contains(err.Error(), "terminal") {
		t.Fatal(err)
	}
}

func TestIdentityMismatch(t *testing.T) {
	c, state, _ := fixture(t)
	m := c.manifests(childID)
	m["pod"]["spec"].(map[string]any)["containers"].([]any)[0].(map[string]any)["image"] = "foreign:image"
	saveState(t, state, m)
	if _, err := c.Connect(context.Background(), childID, true); err == nil {
		t.Fatal("accepted changed image")
	}
}

func TestRecoverRetainedPVCAndCreateRace(t *testing.T) {
	c, state, log := fixture(t)
	m := c.manifests(childID)
	saveState(t, state, map[string]object{"pvc": m["pvc"]})
	t.Setenv("KUBE_CREATE_RACE", "1")
	conn, err := c.Reconnect(context.Background(), childID)
	if err != nil {
		t.Fatal(err)
	}
	conn.Close()
	b, _ := os.ReadFile(log)
	if strings.Count(string(b), "create -f -") != 2 {
		t.Fatal(string(b))
	}
}

func TestListAndDeleteScope(t *testing.T) {
	c, state, log := fixture(t)
	saveState(t, state, c.manifests(childID))
	if _, err := c.List(context.Background()); err != nil {
		t.Fatal(err)
	}
	if err := c.Delete(context.Background(), childID); err != nil {
		t.Fatal(err)
	}
	b, _ := os.ReadFile(log)
	s := string(b)
	if !strings.Contains(s, "-l "+ownerLabel+"="+c.owner) ||
		!strings.Contains(s, "delete --raw /api/v1/namespaces/workers/pods/"+name(childID)) {
		t.Fatal(s)
	}
}

func TestForwardStartError(t *testing.T) {
	c, _, _ := fixture(t)
	t.Setenv("PATH", t.TempDir())
	if _, err := c.forward(
		context.Background(),
		childID,
	); err == nil ||
		!strings.Contains(err.Error(), "start worker port-forward") {
		t.Fatal(err)
	}
}

func TestConfigBoundaries(t *testing.T) {
	c, _, _ := fixture(t)
	for _, tc := range []struct {
		name   string
		change func(*Config)
	}{
		{"blank model", func(c *Config) { c.Model = " " }},
		{"blank effort", func(c *Config) { c.Effort = " " }},
		{"empty effort", func(c *Config) { c.Effort = "" }},
		{"zero window", func(c *Config) { c.Window = 0 }},
		{"negative window", func(c *Config) { c.Window = -1 }},
		{"context slash", func(c *Config) { c.Context = "a/b" }},
		{"blank context", func(c *Config) { c.Context = " " }},
		{"namespace slash", func(c *Config) { c.Namespace = "a/b" }},
		{"namespace uppercase", func(c *Config) { c.Namespace = "Workers" }},
		{"namespace dot", func(c *Config) { c.Namespace = "a.b" }},
		{"namespace length", func(c *Config) { c.Namespace = strings.Repeat("a", 64) }},
		{"namespace edge", func(c *Config) { c.Namespace = "-workers" }},
	} {
		t.Run(tc.name, func(t *testing.T) {
			cfg := c.config
			tc.change(&cfg)
			if _, err := New(cfg); err == nil {
				t.Fatal("accepted invalid config")
			}
		})
	}
}

func TestWorkerSessionArgument(t *testing.T) {
	c, _, _ := fixture(t)
	spec := c.manifests(childID)["pod"]["spec"].(map[string]any)
	command := spec["containers"].([]any)[0].(map[string]any)["command"].([]any)
	for i, arg := range command {
		if arg == "--session" && i+1 < len(command) && command[i+1] == childID {
			return
		}
	}
	t.Fatal("missing full child session ID", command)
}

func TestSecretWithoutPVCRefused(t *testing.T) {
	c, state, log := fixture(t)
	saveState(t, state, map[string]object{"secret": c.manifests(childID)["secret"]})
	if conn, err := c.Connect(t.Context(), childID, true); err == nil {
		conn.Close()
		t.Fatal("recreated lost storage")
	}
	b, _ := os.ReadFile(log)
	if strings.Contains(string(b), "create") {
		t.Fatal(string(b))
	}
}

func TestReconnectRequiresRetainedPVC(t *testing.T) {
	for _, secret := range []bool{false, true} {
		t.Run(fmt.Sprint(secret), func(t *testing.T) {
			c, state, log := fixture(t)
			m := map[string]object{}
			if secret {
				m["secret"] = c.manifests(childID)["secret"]
			}
			saveState(t, state, m)
			if _, err := c.Reconnect(t.Context(), childID); !errors.Is(err, ErrStateLost) {
				t.Fatalf("want state lost, got %v", err)
			}
			b, _ := os.ReadFile(log)
			if strings.Contains(string(b), "create") {
				t.Fatal(string(b))
			}
		})
	}
}
