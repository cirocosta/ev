package cli

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"sync"
	"testing"
)

func TestKubernetesIdentityIsStableAcrossConcurrentCallers(t *testing.T) {
	p := paths{State: filepath.Join(t.TempDir(), "new-state")}
	var wg sync.WaitGroup
	keys := make(chan []byte, 10)
	for range 10 {
		wg.Go(func() {
			key, err := p.kubernetesKey(t.Context())
			if err != nil {
				t.Error(err)
			}
			keys <- key
		})
	}
	wg.Wait()
	close(keys)
	want, err := p.kubernetesKey(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	for key := range keys {
		if len(key) != 32 || !bytes.Equal(key, want) {
			t.Fatalf("identity changed: %x, want %x", key, want)
		}
	}
	info, err := os.Stat(filepath.Join(p.State, "kubernetes-key"))
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("identity permissions: %v, %v", info, err)
	}
}

func TestKubernetesIdentityRefusesUnsafeOrInvalidFiles(t *testing.T) {
	for _, mode := range []os.FileMode{0o600, 0o644} {
		t.Run(mode.String(), func(t *testing.T) {
			p := paths{State: t.TempDir()}
			path := filepath.Join(p.State, "kubernetes-key")
			if err := os.WriteFile(path, []byte("not-a-key"), mode); err != nil {
				t.Fatal(err)
			}
			if _, err := p.kubernetesKey(t.Context()); err == nil {
				t.Fatal("accepted unsafe or invalid identity")
			}
			data, err := os.ReadFile(path)
			if err != nil || string(data) != "not-a-key" {
				t.Fatalf("overwrote identity: %q, %v", data, err)
			}
		})
	}
}

func TestKubernetesConfigurationIsOptInAndExplicit(t *testing.T) {
	p := paths{ConfigDir: t.TempDir()}
	if settings, err := p.kubernetes(); err != nil || settings != nil {
		t.Fatalf("absent settings: %+v, %v", settings, err)
	}
	path := filepath.Join(p.ConfigDir, "settings.json")
	for _, test := range []struct {
		body                string
		configured, invalid bool
	}{
		{`{"model":"m"}`, false, false},
		{`{"kubernetes":{"context":"kind-kind","namespace":"ev-test","image":"worker:local"}}`, true, false},
		{`{"kubernetes":`, false, true},
		{`{"kubernetes":"current"}`, false, true},
	} {
		if err := os.WriteFile(path, []byte(test.body), 0o600); err != nil {
			t.Fatal(err)
		}
		settings, err := p.kubernetes()
		if (err != nil) != test.invalid || (settings != nil) != test.configured {
			t.Errorf("%s: %+v, %v", test.body, settings, err)
		}
	}
}

func TestKubernetesDisabledNeedsNoIdentityOrCredentials(t *testing.T) {
	a := app{
		paths: paths{ConfigDir: t.TempDir()},
		io:    IO{Getenv: func(string) string { return "" }},
	}
	cluster, provider, err := a.kubernetes(context.Background())
	if err != nil || cluster != nil || provider != nil {
		t.Fatalf("disabled backend: %v, %v, %v", cluster, provider, err)
	}
}

func TestKubernetesUsesCodexDefaultsOrExplicitModel(t *testing.T) {
	for _, test := range []struct {
		provider, model, worker, want string
	}{
		{"codex", "custom-codex-model", "", "custom-codex-model"},
		{"claude", "opus", "", defaultModel},
		{"claude", "opus", "worker-model", "worker-model"},
	} {
		t.Run(test.provider+test.worker, func(t *testing.T) {
			p := paths{ConfigDir: t.TempDir(), State: t.TempDir()}
			body := `{"provider":"` + test.provider + `","model":"` + test.model + `","kubernetes":{"context":"kind-kind","namespace":"workers","image":"worker:local","model":"` + test.worker + `"}}`
			if err := os.WriteFile(
				filepath.Join(p.ConfigDir, "settings.json"),
				[]byte(body),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			a := app{paths: p, io: IO{Getenv: func(string) string { return "" }}}
			cluster, provider, err := a.kubernetes(t.Context())
			if err != nil {
				t.Fatal(err)
			}
			if cluster.Name() != "kubernetes/kind-kind/workers" || provider.Model() != test.want {
				t.Fatalf(
					"target %s, model %s; want %s",
					cluster.Name(),
					provider.Model(),
					test.want,
				)
			}
		})
	}
}

func TestWorkerTokenRejectsOversizedAndMalformedSecrets(t *testing.T) {
	for _, data := range []string{"", "token", string(bytes.Repeat([]byte("a"), 256))} {
		path := filepath.Join(t.TempDir(), "token")
		if err := os.WriteFile(path, []byte(data), 0o440); err != nil {
			t.Fatal(err)
		}
		if _, err := workerToken(path); err == nil {
			t.Fatalf("accepted token of length %d", len(data))
		}
	}
}
