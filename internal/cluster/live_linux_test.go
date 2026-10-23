//go:build linux && amd64

package cluster

import (
	"context"
	"crypto/sha256"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"golang.org/x/sys/unix"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
	"github.com/cirocosta/ev/internal/microvm"
)

func TestLiveMachineOwnerRetainsStorage(t *testing.T) {
	if os.Getenv("EV_MICROVM_ASSETS") == "" || os.Getenv("EV_MICROVM_ROOTFS") == "" {
		t.Skip("set EV_MICROVM_ASSETS and EV_MICROVM_ROOTFS for real KVM verification")
	}
	root, err := os.MkdirTemp("/tmp", "ev-cl-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(root) })
	cmd := exec.Command(os.Args[0], "-test.v", "-test.run=^TestClusterLiveHelper$", "--", root)
	out, err := runClusterLiveHelper(t, cmd, root)
	if err != nil {
		t.Fatalf("live machine owner: %s: %v", out, err)
	}
	t.Log(string(out))
}

// The subprocess owns the actor in process. A private process group fences its
// failure cleanup without changing unrelated tests' process or adoption state.
func runClusterLiveHelper(t *testing.T, cmd *exec.Cmd, root string) ([]byte, error) {
	t.Helper()
	output, err := os.Create(filepath.Join(root, "output"))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = output.Close() }()
	cmd.Stdout, cmd.Stderr = output, output
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(t.Context(), time.Minute)
	defer cancel()
	waitErr := awaitClusterHelperExit(ctx, cmd.Process.Pid)
	// retain the unreaped group leader until teardown, preventing PID reuse.
	killErr := unix.Kill(-cmd.Process.Pid, unix.SIGKILL)
	err = errors.Join(waitErr, killErr, cmd.Wait())
	data, readErr := os.ReadFile(output.Name())
	return data, errors.Join(err, readErr)
}

func awaitClusterHelperExit(ctx context.Context, pid int) error {
	ticker := time.NewTicker(10 * time.Millisecond)
	defer ticker.Stop()
	for {
		var info unix.Siginfo
		err := unix.Waitid(unix.P_PID, pid, &info, unix.WEXITED|unix.WNOHANG|unix.WNOWAIT, nil)
		if err != nil && !errors.Is(err, unix.EINTR) {
			return err
		}
		if info.Signo != 0 {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-ticker.C:
		}
	}
}

func TestClusterLiveHelper(t *testing.T) {
	if len(flag.Args()) != 1 {
		t.Skip("subprocess only")
	}
	root := flag.Args()[0]
	launch, journal, path := clusterLiveFixture(t, root)
	supervisor, err := newMachineSupervisor(t.Context(), journal, launch.effects())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := supervisor.Close(ctx); err != nil {
			t.Error(err)
		}
		// Close timeout cancels only waiting. Never close launch handles while
		// callbacks remain; the outer group deadline bounds this join.
		<-supervisor.done
	})
	if other, err := openMachineJournal(path); !errors.Is(err, fsutil.ErrLocked) {
		if other != nil {
			_ = other.Close()
		}
		t.Fatalf("live owner allowed another journal writer: %v", err)
	}
	for generation := uint64(1); generation <= 2; generation++ {
		status := clusterLiveGeneration(t, supervisor, launch, generation)
		replayed, err := readMachineState(path)
		if err != nil || replayed != status.Recorded {
			t.Fatalf("replay differs from drained recorded state: %+v %v", replayed, err)
		}
	}
	t.Log(
		"real machine journal and owner completed two forced-stop generations; retained disk boot counter advanced from 1 to 2; replay matched recorded state",
	)
}

func clusterLiveGeneration(
	t *testing.T,
	s *machineSupervisor,
	l *machineLaunch,
	generation uint64,
) supervisorStatus {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 20*time.Second)
	defer cancel()
	if _, err := s.Start(ctx, event.NewID(), generation-1); err != nil {
		t.Fatal(err)
	}
	status := awaitSupervisor(t, s, func(status supervisorStatus) bool {
		return status.Err != nil || status.Recorded.Phase == event.MachineRunning && !status.Pending
	})
	if status.Err != nil || !status.Fenced || status.Recorded.Ready != (event.MachineReady{}) ||
		status.Recorded.Start.Run.Generation != generation {
		t.Fatalf("boot acceptance became guest readiness or wrong generation: %+v", status)
	}
	awaitClusterGuest(t, status.Recorded, l, generation)
	if _, err := s.Start(ctx, event.NewID(), generation-1); err == nil {
		t.Fatal("fresh duplicate operation launched a second writer")
	}
	unchanged, err := s.Status(ctx)
	if err != nil || unchanged.Recorded != status.Recorded {
		t.Fatalf("duplicate start changed recorded authority: %+v %v", unchanged, err)
	}
	checkClusterDiskLocks(t, status.Recorded, true)
	if _, err := s.Stop(ctx, event.MachineStop{
		Run: status.Recorded.Start.Run, Operation: event.NewID(),
	}); err != nil {
		t.Fatal(err)
	}
	stopped := awaitSupervisor(t, s, func(status supervisorStatus) bool {
		return status.Err != nil ||
			status.Recorded.Phase == event.MachineIdle && !status.Pending && !status.StopPending
	})
	if stopped.Err != nil || stopped.Recorded.Stopped.Clean || !stopped.Fenced ||
		stopped.Recorded.Storage != status.Recorded.Storage {
		t.Fatalf("forced stop lost storage or claimed clean readiness: %+v", stopped)
	}
	checkClusterDiskLocks(t, stopped.Recorded, false)
	return stopped
}

func awaitClusterGuest(
	t *testing.T,
	state event.MachineState,
	launch *machineLaunch,
	generation uint64,
) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	path := filepath.Join(launch.logs.Name(), state.Start.Run.ID+".log")
	for {
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		marker := fmt.Sprintf("EV_MICROVM_READY %d", generation)
		lines := strings.Split(string(data), "\n")
		for _, line := range lines[:len(lines)-1] {
			if strings.TrimSuffix(line, "\r") == marker {
				return
			}
		}
		select {
		case <-ctx.Done():
			t.Fatalf("synthetic guest did not retain boot counter %d: %s", generation, data)
		case <-time.After(20 * time.Millisecond):
		}
	}
}

func checkClusterDiskLocks(t *testing.T, state event.MachineState, busy bool) {
	t.Helper()
	for _, path := range []string{state.Create.RootDisk, state.Create.DataDisk} {
		file, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			t.Fatal(err)
		}
		err = unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB)
		_ = file.Close()
		if busy && !errors.Is(err, unix.EWOULDBLOCK) || !busy && err != nil {
			t.Fatalf("disk lock busy=%v for %s: %v", busy, path, err)
		}
	}
}

func clusterLiveFixture(t *testing.T, root string) (*machineLaunch, *machineJournal, string) {
	t.Helper()
	state, runtime, id := filepath.Join(root, "state"), filepath.Join(root, "run"), event.NewID()
	for _, path := range []string{filepath.Join(state, "images"), filepath.Join(state, "assets"), filepath.Join(state, "machines", id, "logs"), filepath.Join(runtime, "machines")} {
		if err := os.MkdirAll(path, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	launch, err := openMachineLaunch(state, runtime, id)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = launch.Close() })
	assets := os.Getenv("EV_MICROVM_ASSETS")
	recipe := imageRecipe{
		Schema: 1, Platform: "linux/amd64", BootAPI: 1, VMMVersion: microvm.Version,
		GuestBuild: "synthetic-fixture", GuestAPI: 1,
	}
	recipe.VMM = importClusterLiveAsset(
		t,
		launch.assets,
		filepath.Join(assets, "release-v1.17.0-x86_64", "firecracker-v1.17.0-x86_64"),
		"99ad0f5cd0514a88aad0e9ae8cfdb3cc3b4ab9d190e1194602406c786b5de7a5",
	)
	recipe.Kernel = importClusterLiveAsset(
		t,
		launch.assets,
		filepath.Join(assets, "vmlinux"),
		"946e164b5a50675341a5d0a6ac2b516711806267ed0c73e17c6289c97aad81ea",
	)
	recipe.Root = importClusterLiveAsset(t, launch.assets, os.Getenv("EV_MICROVM_ROOTFS"), "")
	image, err := writeImageRecipe(filepath.Join(state, "images"), recipe)
	if err != nil {
		t.Fatal(err)
	}
	rootDisk, dataDisk := launch.diskPaths()
	copyClusterRoot(t, launch.assets, recipe.Root, rootDisk)
	data, err := os.OpenFile(dataDisk, os.O_CREATE|os.O_EXCL|os.O_RDWR, 0o600)
	if err != nil {
		t.Fatal(err)
	}
	if err := errors.Join(data.Truncate(32<<20), data.Close()); err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command("mkfs.ext4", "-q", "-F", "-O", "^metadata_csum_seed,^orphan_file", dataDisk).
		CombinedOutput(); err != nil {
		t.Fatalf("format synthetic data: %s: %v", out, err)
	}
	formatted, err := os.OpenFile(dataDisk, os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	if err := errors.Join(
		formatted.Sync(),
		formatted.Close(),
		syncMachineDirectory(launch.disks.Name()),
	); err != nil {
		t.Fatal(err)
	}
	create := event.MachineCreate{
		Operation: event.NewID(), ID: id, StoreID: event.NewID(), Name: "live-worker",
		Image: image, RootDisk: rootDisk, DataDisk: dataDisk,
		CPUs: 1, MemoryMiB: 128, Build: recipe.GuestBuild, API: recipe.GuestAPI,
	}
	path := filepath.Join(launch.disks.Name(), "machine.jsonl")
	journal, err := createMachineJournal(path, event.MachineEvent{
		Seq: 1, Time: time.Now(), Type: event.TypeMachineCreate, Create: &create,
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = journal.Close() })
	if err := journal.Append(event.MachineEvent{
		Seq: 2, Time: time.Now(), Type: event.TypeMachineStorage,
		Storage: &event.MachineStorage{
			Machine: id, Operation: create.Operation,
			Root: launchTestIdentity(t, rootDisk), Data: launchTestIdentity(t, dataDisk),
		},
	}); err != nil {
		t.Fatal(err)
	}
	return launch, journal, path
}

func importClusterLiveAsset(t *testing.T, assets *imageAssets, path, expected string) imageContent {
	t.Helper()
	file, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = file.Close() }()
	hash := sha256.New()
	count, err := io.Copy(hash, file)
	if err != nil {
		t.Fatal(err)
	}
	content := imageContent{SHA256: fmt.Sprintf("%x", hash.Sum(nil)), Bytes: count}
	if expected != "" && content.SHA256 != expected {
		t.Fatal("unverified live asset: " + path)
	}
	verified, err := assets.Import(t.Context(), content, file)
	if err != nil {
		t.Fatal(err)
	}
	_ = verified.Close()
	return content
}

func copyClusterRoot(t *testing.T, assets *imageAssets, content imageContent, path string) {
	t.Helper()
	input, err := assets.Open(t.Context(), content)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = input.Close() }()
	output, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		t.Fatal(err)
	}
	_, copyErr := io.Copy(output, input)
	if err := errors.Join(copyErr, output.Sync(), output.Close()); err != nil {
		t.Fatal(err)
	}
}
