//go:build linux && cowexperiment

package project

import (
	"bytes"
	"context"
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// TestCOWPinnedEVBuild is opt-in because it downloads the pinned module graph
// and compiles a real program. The fixture toolchain is supplied by the operator.
func TestCOWPinnedEVBuild(t *testing.T) { testCOWPinnedEVBuild(t, false) }

func TestCOWPinnedEVIncrementalBuild(t *testing.T) { testCOWPinnedEVBuild(t, true) }

func testCOWPinnedEVBuild(t *testing.T, incremental bool) {
	archive, goBinary := os.Getenv("EV_COW_SOURCE_ARCHIVE"), os.Getenv("EV_COW_GO")
	if archive == "" || goBinary == "" {
		t.Skip("set EV_COW_SOURCE_ARCHIVE and EV_COW_GO for the real build workload")
	}
	if os.Getenv("EV_COW_EXPERIMENT") != "1" {
		t.Skip("privileged disposable-worker experiment")
	}
	p, w, _ := fixture(t)
	setup, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	command := exec.CommandContext(setup, "tar", "-xf", archive, "-C", w.Endpoint)
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("extract pinned source: %v\n%s", err, output)
	}
	fixtureGit(t, w.Endpoint, "add", ".")
	fixtureGit(t, w.Endpoint, "commit", "-m", "import pinned ev source")
	archiveBytes, err := os.ReadFile(archive)
	if err != nil {
		t.Fatal(err)
	}
	caches := t.TempDir()
	modules := filepath.Join(caches, "modules")
	directoryCache, cowCache := filepath.Join(caches, "directory"), filepath.Join(caches, "cow")
	setupEnv := cowGoEnvironment(modules, directoryCache, false)
	cowGo(setup, t, goBinary, w.Endpoint, setupEnv, "mod", "download")
	verify := cowGo(setup, t, goBinary, w.Endpoint, setupEnv, "mod", "verify")
	cowPrintJSON(
		t,
		"COW_BUILD_SOURCE",
		map[string]any{
			"source_commit":       os.Getenv("EV_COW_SOURCE_COMMIT"),
			"archive_sha256":      fmt.Sprintf("%x", sha256.Sum256(archiveBytes)),
			"go_version":          cowGo(setup, t, goBinary, w.Endpoint, setupEnv, "version"),
			"module_verification": verify,
		},
	)
	outputs := []string{filepath.Join(caches, "directory-ev"), filepath.Join(caches, "cow-ev")}
	// compiler population can dominate a cold workload; perform it before the
	// bounded storage lab and outside every reported sample.
	for i, cache := range []string{directoryCache, cowCache} {
		env := cowGoEnvironment(modules, cache, true)
		cowGo(
			setup,
			t,
			goBinary,
			w.Endpoint,
			env,
			"build",
			"-trimpath",
			"-mod=readonly",
			"-o",
			outputs[i],
			"./cmd/ev",
		)
		cowGo(
			setup,
			t,
			goBinary,
			w.Endpoint,
			env,
			"test",
			"-trimpath",
			"-mod=readonly",
			"-run=^$",
			"-count=1",
			"./internal/project",
			"./internal/event",
		)
	}
	l := newCOWLab(t)
	commit, err := p.Select(l.ctx, w)
	l.check(err)
	base := l.base(p, w, commit)
	l.check(p.Checkout(l.ctx, w, commit, RecipeKey(w, commit)))
	// use a new child allocation; source bases and private directory copies keep
	// private Git administration even though their module-download cache is shared.
	request := *w
	request.ID = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
	request.Branch = "ev/task/" + request.ID
	cowPath := cowOwnedMountpoint(l)
	l.check(cowCreateChild(l.ctx, l.snaps, base, cowPath, &request, commit))
	cowPath, done := l.mounted(request.ID)
	directoryEnv := cowGoEnvironment(modules, directoryCache, true)
	cowEnv := cowGoEnvironment(modules, cowCache, true)
	paths := []string{w.Path, cowPath}
	envs := [][]string{directoryEnv, cowEnv}
	// warm each private compiler cache and assert tests before starting timings.
	for i := range paths {
		cowGo(l.ctx, t,
			goBinary,
			paths[i],
			envs[i],
			"build",
			"-trimpath",
			"-mod=readonly",
			"-o",
			outputs[i],
			"./cmd/ev",
		)
		cowGo(l.ctx, t,
			goBinary,
			paths[i],
			envs[i],
			"test",
			"-trimpath",
			"-mod=readonly",
			"-count=1",
			"./internal/project",
			"./internal/event",
		)
	}
	pair := cowBuildPair{
		t:        t,
		ctx:      l.ctx,
		goBinary: goBinary,
		paths:    paths,
		envs:     envs,
		outputs:  outputs,
	}
	pair.measure(incremental)
	first, err := os.ReadFile(outputs[0])
	l.check(err)
	second, err := os.ReadFile(outputs[1])
	l.check(err)
	if !bytes.Equal(first, second) {
		t.Fatal("directory and COW builds differ")
	}
	cowPrintJSON(
		t,
		"COW_BUILD_BINARY",
		map[string]any{"sha256": fmt.Sprintf("%x", sha256.Sum256(first)), "bytes": len(first)},
	)
	for _, path := range paths {
		if status := fixtureGit(t, path, "status", "--porcelain"); status != "" {
			t.Fatalf("build changed source tree: %s", status)
		}
		l.check(independentAdmin(filepath.Join(path, ".git")))
	}
	// retain dirty source, staged state and an untracked file through remount;
	// also prove modifications stay private to the COW copy after real builds.
	retained := filepath.Join(cowPath, "cow-retained")
	l.check(os.WriteFile(retained, []byte("staged"), 0o600))
	fixtureGit(t, cowPath, "add", "cow-retained")
	l.check(os.WriteFile(retained, []byte("dirty"), 0o600))
	l.check(os.WriteFile(filepath.Join(cowPath, "cow-untracked"), []byte("private"), 0o600))
	l.check(syncTree(cowPath))
	done()
	cowPath, _ = l.mounted(request.ID)
	assertCOWFile(t, cowPath, "cow-retained", "dirty")
	assertCOWFile(t, cowPath, "cow-untracked", "private")
	if fixtureGit(t, cowPath, "show", ":cow-retained") != "staged" {
		t.Fatal("build workspace index was reset")
	}
	if _, err := os.Stat(filepath.Join(w.Path, "cow-retained")); !os.IsNotExist(err) {
		t.Fatalf("private build mutation reached directory counterpart: %v", err)
	}
}

func cowGoEnvironment(modules, cache string, offline bool) []string {
	env := append(
		os.Environ(),
		"GOTOOLCHAIN=local",
		"CGO_ENABLED=0",
		"GOMODCACHE="+modules,
		"GOCACHE="+cache,
		"GOFLAGS=",
	)
	if offline {
		env = append(env, "GOPROXY=off", "GOSUMDB=off")
	}
	return env
}

func cowGo(
	ctx context.Context,
	t *testing.T,
	binary, path string,
	env []string,
	args ...string,
) string {
	t.Helper()
	command := exec.CommandContext(ctx, binary, args...)
	command.Dir = path
	command.Env = env
	output, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("Go %v in %s: %v\n%s", args, path, err, output)
	}
	return string(output)
}

// a pair shares downloaded immutable module data, never mutable compiler caches.
type cowBuildPair struct {
	t              *testing.T
	ctx            context.Context
	goBinary       string
	paths, outputs []string
	envs           [][]string
}

const cowIncrementalFile = "cmd/ev/cow_experiment_incremental.go"

func (p cowBuildPair) measure(incremental bool) {
	p.t.Helper()
	toolDir := strings.TrimSpace(
		cowGo(p.ctx, p.t, p.goBinary, p.paths[0], p.envs[0], "env", "GOTOOLDIR"),
	)
	for sample := range cowSampleCount(p.t) {
		if incremental {
			p.edit(sample)
		}
		for _, i := range []int{sample % 2, 1 - sample%2} {
			p.build(i, sample, incremental, toolDir)
			if !incremental {
				p.testPackages(i, sample, "ev_build")
			}
		}
	}
	if incremental {
		for i, path := range p.paths {
			p.testPackages(i, 0, "ev_incremental")
			if err := os.Remove(filepath.Join(path, cowIncrementalFile)); err != nil {
				p.t.Fatal(err)
			}
		}
	}
}

func (p cowBuildPair) edit(sample int) {
	p.t.Helper()
	source := []byte(fmt.Sprintf("package main\nconst cowExperimentBuildIteration = %d\n", sample))
	for _, path := range p.paths {
		filename := filepath.Join(path, cowIncrementalFile)
		if sample == 0 {
			if _, err := os.Lstat(filename); !os.IsNotExist(err) {
				p.t.Fatalf(
					"incremental fixture path already exists or cannot be inspected: %v",
					err,
				)
			}
		}
		if err := os.WriteFile(filename, source, 0o600); err != nil {
			p.t.Fatal(err)
		}
	}
}

func (p cowBuildPair) build(index, sample int, incremental bool, toolDir string) {
	p.t.Helper()
	label := []string{"directory", "cow"}[index]
	phase := "ev_build/" + label + "/warm_build"
	args := []string{"build", "-trimpath", "-mod=readonly", "-o", p.outputs[index], "./cmd/ev"}
	if incremental {
		phase = "ev_incremental/" + label + "/build"
		args = append([]string{"build", "-x"}, args[1:]...)
	}
	output := ""
	measureCOW(
		p.t,
		phase,
		sample,
		func() { output = cowGo(p.ctx, p.t, p.goBinary, p.paths[index], p.envs[index], args...) },
	)
	if incremental {
		cowCheckCompileAndLink(p.t, output, toolDir)
		cowPrintJSON(
			p.t,
			"COW_INCREMENTAL",
			map[string]any{
				"counterpart":  label,
				"sample":       sample,
				"main_compile": true,
				"link":         true,
			},
		)
	}
}

func (p cowBuildPair) testPackages(index, sample int, prefix string) {
	p.t.Helper()
	label := []string{"directory", "cow"}[index]
	measureCOW(p.t, prefix+"/"+label+"/package_tests", sample, func() {
		cowGo(
			p.ctx,
			p.t,
			p.goBinary,
			p.paths[index],
			p.envs[index],
			"test",
			"-trimpath",
			"-mod=readonly",
			"-count=1",
			"./internal/project",
			"./internal/event",
		)
	})
}

func cowCheckCompileAndLink(t *testing.T, output, toolDir string) {
	t.Helper()
	compiled, linked := false, false
	for _, line := range strings.Split(output, "\n") {
		if cowToolInvocation(line, filepath.Join(toolDir, "compile")) &&
			strings.Contains(line, " -p main ") &&
			strings.Contains(line, filepath.Base(cowIncrementalFile)) {
			compiled = true
		}
		if cowToolInvocation(line, filepath.Join(toolDir, "link")) {
			linked = true
		}
	}
	if !compiled || !linked {
		t.Fatalf(
			"source edit did not invoke main-package compile and link (compile=%v link=%v):\n%s",
			compiled,
			linked,
			output,
		)
	}
}

func cowToolInvocation(line, tool string) bool {
	fields := strings.Fields(line)
	// go -x may prefix a real tool command with environment assignments,
	// for example GOROOT='' before invoking the linker.
	for len(fields) > 0 && strings.Contains(fields[0], "=") {
		fields = fields[1:]
	}
	return len(fields) > 0 && fields[0] == tool
}
