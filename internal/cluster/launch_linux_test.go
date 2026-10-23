//go:build linux && amd64

package cluster

import (
	"context"
	"crypto/sha256"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"

	"github.com/cirocosta/ev/internal/event"
)

type launchFixture struct {
	launch *machineLaunch
	state  event.MachineState
}

func newLaunchFixture(t *testing.T, binary []byte) launchFixture {
	t.Helper()
	state := t.TempDir()
	if err := os.Chmod(state, 0o700); err != nil {
		t.Fatal(err)
	}
	runtime, err := os.MkdirTemp("/tmp", "")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(runtime) })
	id := event.NewID()
	for _, path := range []string{filepath.Join(state, "images"), filepath.Join(state, "assets"), filepath.Join(state, "machines", id, "logs"), filepath.Join(runtime, "machines")} {
		if err := os.MkdirAll(path, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	recipe := testImageRecipe()
	contents := [][]byte{binary, []byte("kernel"), []byte("root image")}
	targets := []*imageContent{&recipe.VMM, &recipe.Kernel, &recipe.Root}
	for i, data := range contents {
		*targets[i] = imageContent{
			SHA256: fmt.Sprintf("%x", sha256.Sum256(data)),
			Bytes:  int64(len(data)),
		}
		if err := os.WriteFile(
			filepath.Join(state, "assets", targets[i].SHA256),
			data,
			0o500,
		); err != nil {
			t.Fatal(err)
		}
	}
	image, err := writeImageRecipe(filepath.Join(state, "images"), recipe)
	if err != nil {
		t.Fatal(err)
	}
	l, err := openMachineLaunch(state, runtime, id)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = l.Close() })
	root, data := l.diskPaths()
	for _, path := range []string{root, data} {
		if err := os.WriteFile(path, []byte("dirty retained data"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	s := event.MachineState{
		Phase: event.MachinePrepared,
		Create: event.MachineCreate{
			ID:        id,
			StoreID:   event.NewID(),
			Operation: event.NewID(),
			Image:     image,
			RootDisk:  root,
			DataDisk:  data,
			CPUs:      1,
			MemoryMiB: 128,
			Build:     recipe.GuestBuild,
			API:       recipe.GuestAPI,
		},
	}
	s.Storage = event.MachineStorage{
		Machine:   id,
		Operation: s.Create.Operation,
		Root:      launchTestIdentity(t, root),
		Data:      launchTestIdentity(t, data),
	}
	return launchFixture{l, s}
}

func launchTestIdentity(t *testing.T, path string) event.MachineFile {
	t.Helper()
	var stat unix.Stat_t
	if err := unix.Stat(path, &stat); err != nil {
		t.Fatal(err)
	}
	return event.MachineFile{Device: stat.Dev, Inode: stat.Ino, Size: stat.Size}
}

func (f launchFixture) prepared(t *testing.T) event.MachineState {
	t.Helper()
	start, err := f.launch.prepare(t.Context(), f.state, event.NewID())
	if err != nil {
		t.Fatal(err)
	}
	s := f.state
	s.Start = start
	s.Phase = event.MachineStarting
	return s
}

func TestLaunchPreparedRetainsDirtyDisks(t *testing.T) {
	path := filepath.Join(t.TempDir(), "fixture")
	if out, err := exec.Command("go", "build", "-o", path, "../microvm/testdata/firecracker-api").
		CombinedOutput(); err != nil {
		t.Fatalf("build fixture: %v\n%s", err, out)
	}
	binary, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	f := newLaunchFixture(t, binary)
	s := f.prepared(t)
	runtime, err := f.launch.effects().start(t.Context(), s)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = runtime.Close() })
	if err := f.launch.verifyStopped(t.Context(), s); err == nil {
		t.Fatal("accepted live disk writer")
	}
	if err := runtime.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(filepath.Join(f.launch.state, "assets")); err != nil {
		t.Fatal(err)
	}
	if err := f.launch.verifyStopped(t.Context(), s); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{s.Create.RootDisk, s.Create.DataDisk} {
		bytes, err := os.ReadFile(path)
		if err != nil || string(bytes) != "dirty retained data" {
			t.Fatalf("retained storage: %q, %v", bytes, err)
		}
	}
	log := filepath.Join(f.launch.logs.Name(), s.Start.Run.ID+".log")
	info, err := os.Stat(log)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("private log: %v %v", info, err)
	}
}

func TestLaunchRejectsUntrustedState(t *testing.T) {
	for _, kind := range []string{"root path", "data path", "build", "api", "inode", "size", "missing", "link", "hardlink", "busy", "directory permissions", "generation overflow"} {
		t.Run(kind, func(t *testing.T) {
			f := newLaunchFixture(t, []byte("not executed"))
			s := f.state
			switch kind {
			case "root path":
				s.Create.RootDisk = filepath.Join(t.TempDir(), "foreign")
			case "data path":
				s.Create.DataDisk = s.Create.RootDisk
			case "build":
				s.Create.Build = "wrong"
			case "api":
				s.Create.API++
			case "inode":
				s.Storage.Data.Inode++
			case "size":
				s.Storage.Data.Size++
			case "missing":
				if err := os.Remove(s.Create.DataDisk); err != nil {
					t.Fatal(err)
				}
			case "link":
				if err := os.Remove(s.Create.DataDisk); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(s.Create.RootDisk, s.Create.DataDisk); err != nil {
					t.Fatal(err)
				}
			case "hardlink":
				if err := os.Link(s.Create.DataDisk, s.Create.DataDisk+".link"); err != nil {
					t.Fatal(err)
				}
			case "busy":
				file, err := os.OpenFile(s.Create.DataDisk, os.O_RDWR, 0)
				if err != nil {
					t.Fatal(err)
				}
				defer func() { _ = file.Close() }()
				if err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
					t.Fatal(err)
				}
			case "directory permissions":
				if err := os.Chmod(f.launch.disks.Name(), 0o755); err != nil {
					t.Fatal(err)
				}
			case "generation overflow":
				s.Start.Run.Generation = ^uint64(0)
			}
			if _, err := f.launch.prepare(t.Context(), s, event.NewID()); err == nil {
				t.Fatal("accepted invalid storage/configuration")
			}
			logs, err := os.ReadDir(f.launch.logs.Name())
			if err != nil || len(logs) != 0 {
				t.Fatalf("prepare created log: %v %v", logs, err)
			}
		})
	}
}

func TestLaunchConfigCannotBeChangedAfterIntent(t *testing.T) {
	for _, kind := range []string{"config", "directory", "resources", "operation", "run", "missing asset", "existing log", "canceled"} {
		t.Run(kind, func(t *testing.T) {
			f := newLaunchFixture(t, []byte("not executed"))
			s := f.prepared(t)
			ctx := t.Context()
			switch kind {
			case "config":
				s.Start.Config = "bad"
			case "directory":
				s.Start.Directory = filepath.Join(t.TempDir(), s.Start.Run.ID)
			case "resources":
				s.Create.CPUs++
			case "operation":
				s.Start.Operation = "invalid"
			case "run":
				s.Start.Run.ID = event.NewID()
			case "missing asset":
				if err := os.RemoveAll(filepath.Join(f.launch.state, "assets")); err != nil {
					t.Fatal(err)
				}
			case "existing log":
				if err := os.WriteFile(
					filepath.Join(f.launch.logs.Name(), s.Start.Run.ID+".log"),
					[]byte("preserve"),
					0o600,
				); err != nil {
					t.Fatal(err)
				}
			case "canceled":
				var cancel context.CancelFunc
				ctx, cancel = context.WithCancel(ctx)
				cancel()
			}
			if runtime, err := f.launch.start(ctx, s); err == nil || runtime != nil {
				t.Fatalf("accepted changed intent: %v", err)
			}
			if _, err := os.Lstat(
				f.launch.runDirectory(s.Start.Run),
			); !errors.Is(
				err,
				os.ErrNotExist,
			) {
				t.Fatalf("unexpected runtime: %v", err)
			}
			if err := f.launch.verifyStopped(t.Context(), f.state); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestLaunchConfigIsDeterministic(t *testing.T) {
	f := newLaunchFixture(t, []byte("not executed"))
	s := f.prepared(t)
	if got := f.launch.configHash(s, s.Start.Run); got != s.Start.Config {
		t.Fatalf("hash changed: %s", got)
	}
	changed := s
	changed.Storage.Data.Size++
	if f.launch.configHash(changed, s.Start.Run) == s.Start.Config {
		t.Fatal("disk identity absent from config")
	}
}

func TestLaunchFailsWithoutRepairingPreparedDirectories(t *testing.T) {
	state, runtime := t.TempDir(), t.TempDir()
	if _, err := openMachineLaunch(state, runtime, event.NewID()); err == nil {
		t.Fatal("created missing prepared trees")
	}
	entries, err := os.ReadDir(state)
	if err != nil || len(entries) != 0 {
		t.Fatalf("unexpected preparation: %v %v", entries, err)
	}
}

func TestLaunchFailureRetainsLogAndData(t *testing.T) {
	f := newLaunchFixture(t, []byte("invalid executable"))
	s := f.prepared(t)
	runtime, err := f.launch.start(t.Context(), s)
	if err == nil || runtime != nil {
		t.Fatalf("malformed executable launched: %v", err)
	}
	if err := f.launch.verifyStopped(t.Context(), s); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(f.launch.logs.Name(), s.Start.Run.ID+".log")); err != nil {
		t.Fatalf("failed launch lost diagnostic log: %v", err)
	}
	if _, err := os.Lstat(s.Start.Directory); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("failed launch left endpoints: %v", err)
	}
	data, err := os.ReadFile(s.Create.DataDisk)
	if err != nil || string(data) != "dirty retained data" {
		t.Fatalf("failed launch changed retained data: %q %v", data, err)
	}
}

func TestLaunchRejectsReplacedDirectory(t *testing.T) {
	for _, kind := range []string{"replacement", "symlink"} {
		t.Run(kind, func(t *testing.T) {
			f := newLaunchFixture(t, []byte("not executed"))
			path := f.launch.disks.Name()
			if err := os.Rename(path, path+".retained"); err != nil {
				t.Fatal(err)
			}
			if kind == "symlink" {
				if err := os.Symlink(path+".retained", path); err != nil {
					t.Fatal(err)
				}
			} else {
				if err := os.Mkdir(path, 0o700); err != nil {
					t.Fatal(err)
				}
			}
			if _, err := f.launch.prepare(t.Context(), f.state, event.NewID()); err == nil {
				t.Fatal("accepted replaced directory")
			}
			if err := f.launch.verifyStopped(t.Context(), f.state); err == nil {
				t.Fatal("accepted redirected storage")
			}
		})
	}
}

func TestLaunchConfigIncludesRuntimeContract(t *testing.T) {
	f := newLaunchFixture(t, []byte("not executed"))
	s := f.prepared(t)
	mutations := []func(*event.MachineState){
		func(s *event.MachineState) { s.Create.StoreID = event.NewID() },
		func(s *event.MachineState) { s.Create.CPUs++ },
		func(s *event.MachineState) { s.Create.MemoryMiB++ },
		func(s *event.MachineState) { s.Create.Image = "different" },
		func(s *event.MachineState) { s.Create.Build += "changed" },
		func(s *event.MachineState) { s.Create.API++ },
		func(s *event.MachineState) { s.Start.Run.Generation++ },
		func(s *event.MachineState) { s.Start.Run.ID = event.NewID() },
	}
	for i, mutate := range mutations {
		changed := s
		mutate(&changed)
		if f.launch.configHash(changed, changed.Start.Run) == s.Start.Config {
			t.Fatalf("mutation %d omitted from hash", i)
		}
	}
	// normal runtime roots fit without discarding either runtime identity.
	directory := filepath.Join("/run/user/1000/ev", "machines", s.Start.Run.ID, "vsock_4294967295")
	if len(directory) >= 108 {
		t.Fatalf("normal XDG runtime path exceeds socket budget: %s", directory)
	}
}
