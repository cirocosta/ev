package project

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// BenchmarkProvision times a cold workspace (fresh managed root) and a
// warm one (same root and base) from a bare copy of this repository, or
// of EV_BENCH_REPO when set.
func BenchmarkProvision(b *testing.B) {
	source := os.Getenv("EV_BENCH_REPO")
	if source == "" {
		source = "../.."
	}
	origin := filepath.Join(b.TempDir(), "origin.git")
	if out, err := exec.Command("git", "clone", "-q", "--bare", source, origin).
		CombinedOutput(); err != nil {
		b.Fatalf("clone: %s: %v", out, err)
	}
	branch, err := exec.Command("git", "-C", origin, "symbolic-ref", "--short", "HEAD").Output()
	if err != nil {
		b.Fatal(err)
	}
	d := Definition{Repository: origin, BaseBranch: strings.TrimSpace(string(branch))}
	n := 0
	provision := func(b *testing.B, p *Provisioner) {
		n++
		id := fmt.Sprintf("%032x", n)
		path, _ := p.Path(id)
		w := &event.WorkspaceIntent{
			Materialization: "git-copy-v1",
			RequestHash:     strings.Repeat("f", 64),
			Alias:           "bench",
			Endpoint:        origin,
			EndpointHash:    d.EndpointHash(),
			Repository:      d.Identity(),
			ID:              id,
			Path:            path,
			Branch:          "ev/task/" + id,
			BaseRef:         "refs/heads/" + d.BaseBranch,
		}
		ctx := context.Background()
		commit, err := p.Select(ctx, w)
		if err != nil {
			b.Fatal(err)
		}
		if err := p.Checkout(ctx, w, commit, RecipeKey(w, commit)); err != nil {
			b.Fatal(err)
		}
	}
	b.Run("cold", func(b *testing.B) {
		for b.Loop() {
			b.StopTimer()
			p, err := NewProvisioner(filepath.Join(b.TempDir(), "state"))
			if err != nil {
				b.Fatal(err)
			}
			b.StartTimer()
			provision(b, p)
		}
	})
	b.Run("warm", func(b *testing.B) {
		p, err := NewProvisioner(filepath.Join(b.TempDir(), "state"))
		if err != nil {
			b.Fatal(err)
		}
		provision(b, p)
		for b.Loop() {
			provision(b, p)
		}
	})
}
