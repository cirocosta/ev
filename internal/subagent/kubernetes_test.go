package subagent

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/kube"
	"github.com/cirocosta/ev/internal/tool"
)

func TestKubernetesRejectsInvalidPlacementBeforeProvisioning(t *testing.T) {
	cluster, err := kube.New(
		kube.Config{
			Model:     "test-model",
			Effort:    "high",
			Window:    1000,
			Context:   "kind-test",
			Namespace: "workers",
			Image:     "worker",
			Key:       []byte(strings.Repeat("k", 32)),
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	r := &Runner{Kubernetes: cluster}
	for name, request := range map[string]tool.SubagentRequest{
		"changed context":   {Machine: "kubernetes/other/workers"},
		"changed namespace": {Machine: "kubernetes/kind-test/other"},
		"relative cwd":      {Machine: cluster.Name(), Cwd: "relative"},
		"short stop":        {Machine: cluster.Name(), Action: "stop", Session: "abcd"},
		"missing provider":  {Machine: cluster.Name()},
	} {
		t.Run(name, func(t *testing.T) {
			if err := r.checkKubernetes(request); err == nil {
				t.Fatal("accepted invalid placement")
			}
		})
	}
	if err := r.checkKubernetes(
		tool.SubagentRequest{Machine: cluster.Name(), Action: "stop", Session: event.NewID()},
	); err != nil {
		t.Fatalf("stop must not require inference: %v", err)
	}
	if err := (&Runner{}).checkKubernetes(
		tool.SubagentRequest{Machine: cluster.Name()},
	); err == nil {
		t.Fatal("accepted disabled Kubernetes")
	}
}

func TestMachinesIncludesKubernetesWithoutTailnet(t *testing.T) {
	w := newWorld(t)
	cluster, err := kube.New(
		kube.Config{
			Model:     "test-model",
			Effort:    "high",
			Window:    1000,
			Context:   "kind-test",
			Namespace: "workers",
			Image:     "worker",
			Key:       []byte(strings.Repeat("k", 32)),
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	w.runner.Kubernetes = cluster
	text, err := w.runner.Machines(t.Context(), newCall(t, "machines"))
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{cluster.Name(), "isolated filesystem", "/data/workspace", "host-local inference"} {
		if !strings.Contains(text, want) {
			t.Fatalf("machines missing %q: %s", want, text)
		}
	}
}

func TestKubernetesStopEmptyActionDoesNotCreate(t *testing.T) {
	w := newWorld(t)
	cluster, err := kube.New(
		kube.Config{
			Model:     "model",
			Effort:    "high",
			Window:    1000,
			Context:   "test",
			Namespace: "workers",
			Image:     "worker",
			Key:       []byte(strings.Repeat("k", 32)),
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	log := filepath.Join(dir, "log")
	script := "#!/bin/sh\necho \"$*\" >> '" + log + "'\n"
	if err := os.WriteFile(filepath.Join(dir, "kubectl"), []byte(script), 0o700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", dir+string(os.PathListSeparator)+os.Getenv("PATH"))
	w.runner.Kubernetes = cluster
	w.runner.Inference = fake{w.started}
	observed := w.runner.Observe(t.Context(), newCall(t, "recover"), tool.SubagentRequest{
		Machine: cluster.Name(), Task: "must not replay", Recover: true,
	})
	if !observed.Failed || observed.Facts == nil || observed.Facts.Subagent.Status != event.Failed {
		t.Fatalf("lost storage must fail permanently: %+v", observed)
	}
	result := w.runner.Stop(
		t.Context(),
		newCall(t, "stop"),
		tool.SubagentRequest{Machine: cluster.Name(), Session: event.NewID()},
	)
	if !result.Failed {
		t.Fatal("accepted missing worker")
	}
	b, err := os.ReadFile(log)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(b), "create") || !strings.Contains(string(b), "get pod") {
		t.Fatal(string(b))
	}
}

func TestKubernetesLaunchCallbackFailurePreventsSubmission(t *testing.T) {
	requests := 0
	server := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		requests++
		t.Errorf("unexpected request: %s %s", r.Method, r.URL.Path)
	}))
	defer server.Close()
	c, err := client.Remote(server.URL, "token", "parent")
	if err != nil {
		t.Fatal(err)
	}
	target := &target{
		client: c,
		pump:   func(ctx context.Context) (context.Context, func()) { return ctx, func() {} },
	}
	call := newCall(t, "launch")
	call.ChildLaunching = func() error { return errors.New("append failed") }
	result := target.observe(t.Context(), call, tool.SubagentRequest{Task: "must not run"})
	if !result.Failed || !strings.Contains(result.Text, "append failed") || requests != 0 {
		t.Fatalf("result=%+v requests=%d", result, requests)
	}
}
