package project

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// BenchmarkProvision times a cold workspace (fresh managed root) and a
// warm one (same root and base) from a bare copy of this repository, or
// of EV_BENCH_REPO when set. parallel retains every workspace; use
// -benchtime=200x -cpu=20 to exercise 200 workspaces with 20 creators.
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
	var n atomic.Uint64
	provision := func(p *Provisioner) error {
		id := fmt.Sprintf("%032x", n.Add(1))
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
			return err
		}
		return p.Checkout(ctx, w, commit, RecipeKey(w, commit))
	}
	b.Run("cold", func(b *testing.B) {
		for b.Loop() {
			b.StopTimer()
			p, err := NewProvisioner(filepath.Join(b.TempDir(), "state"))
			if err != nil {
				b.Fatal(err)
			}
			b.StartTimer()
			if err := provision(p); err != nil {
				b.Fatal(err)
			}
		}
	})
	b.Run("warm", func(b *testing.B) {
		p, err := NewProvisioner(filepath.Join(b.TempDir(), "state"))
		if err != nil {
			b.Fatal(err)
		}
		if err := provision(p); err != nil {
			b.Fatal(err)
		}
		for b.Loop() {
			if err := provision(p); err != nil {
				b.Fatal(err)
			}
		}
	})
	b.Run("parallel", func(b *testing.B) {
		p, err := NewProvisioner(filepath.Join(b.TempDir(), "state"))
		if err != nil {
			b.Fatal(err)
		}
		b.ResetTimer()
		b.RunParallel(func(pb *testing.PB) {
			for pb.Next() {
				if err := provision(p); err != nil {
					b.Error(err)
					return
				}
			}
		})
	})
}
