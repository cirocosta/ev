//go:build linux && amd64

package cluster

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"path/filepath"

	"golang.org/x/sys/unix"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/microvm"
)

// machineLaunch realizes already prepared storage. The caller controls the
// ancestors of both roots (including any sticky temporary directory), drains
// supervisor callbacks before Close, and never renames these private trees.
// Host processes with the same UID are outside this administration boundary.
type machineLaunch struct {
	state, runtime, machine   string
	directories               []*os.File
	images, disks, logs, runs *os.File
	assets                    *imageAssets
}

func openMachineLaunch(stateRoot, runtimeRoot, machine string) (*machineLaunch, error) {
	if !event.ValidID(machine) {
		return nil, errors.New("worker launch requires a valid machine identity")
	}
	l := &machineLaunch{state: stateRoot, runtime: runtimeRoot, machine: machine}
	for _, path := range []string{stateRoot, runtimeRoot} {
		if !filepath.IsAbs(path) || filepath.Clean(path) != path {
			return nil, errors.New("worker roots must be absolute and clean")
		}
	}
	if err := l.openDirectories(); err != nil {
		_ = l.Close()
		return nil, err
	}
	return l, nil
}

func (l *machineLaunch) openDirectories() error {
	state, err := l.directory(nil, l.state)
	if err != nil {
		return err
	}
	runtime, err := l.directory(nil, l.runtime)
	if err != nil {
		return err
	}
	if l.images, err = l.directory(state, "images"); err != nil {
		return err
	}
	assets, err := l.directory(state, "assets")
	if err != nil {
		return err
	}
	// imageAssets consumes this checked directory handle directly.
	l.assets = &imageAssets{directory: assets}
	machines, err := l.directory(state, "machines")
	if err != nil {
		return err
	}
	if l.disks, err = l.directory(machines, l.machine); err != nil {
		return err
	}
	if l.logs, err = l.directory(l.disks, "logs"); err != nil {
		return err
	}
	l.runs, err = l.directory(runtime, "machines")
	return err
}

func (l *machineLaunch) directory(parent *os.File, name string) (*os.File, error) {
	fd := unix.AT_FDCWD
	path := name
	if parent != nil {
		fd = int(parent.Fd())
		path = filepath.Join(parent.Name(), name)
	}
	raw, err := unix.Openat(
		fd,
		name,
		unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW|unix.O_CLOEXEC,
		0,
	)
	if err != nil {
		return nil, fmt.Errorf("open prepared worker directory: %w", err)
	}
	file := os.NewFile(uintptr(raw), path)
	if err := checkAssetDirectory(file); err != nil {
		_ = file.Close()
		return nil, err
	}
	l.directories = append(l.directories, file)
	return file, nil
}

func (l *machineLaunch) Close() error {
	var err error
	for _, file := range l.directories {
		err = errors.Join(err, file.Close())
	}
	return err
}

func (l *machineLaunch) effects() supervisorEffects {
	return supervisorEffects{prepare: l.prepare, start: l.start, verifyStopped: l.verifyStopped}
}

func (l *machineLaunch) diskPaths() (string, string) {
	return filepath.Join(l.disks.Name(), "root.ext4"), filepath.Join(l.disks.Name(), "data.ext4")
}

func (l *machineLaunch) runDirectory(run event.MachineRun) string {
	return filepath.Join(l.runs.Name(), run.ID)
}

func (l *machineLaunch) checkState(s event.MachineState) error {
	root, data := l.diskPaths()
	if s.Create.ID != l.machine || s.Create.RootDisk != root || s.Create.DataDisk != data ||
		s.Storage.Machine != l.machine {
		return errors.New("worker storage paths do not match this private machine allocation")
	}
	if !event.ValidID(s.Create.StoreID) || s.Create.StoreID == l.machine || s.Create.CPUs < 1 ||
		s.Create.CPUs > 32 ||
		s.Create.MemoryMiB < 128 ||
		s.Create.MemoryMiB > 65536 {
		return errors.New("worker launch requires valid identity and bounded resources")
	}
	if s.Storage.Root.Inode == 0 || s.Storage.Data.Inode == 0 || s.Storage.Root.Size <= 0 ||
		s.Storage.Data.Size <= 0 ||
		s.Storage.Root.Device == s.Storage.Data.Device &&
			s.Storage.Root.Inode == s.Storage.Data.Inode {
		return errors.New("worker launch requires distinct recorded storage identities")
	}
	return nil
}

func (l *machineLaunch) recipe(s event.MachineState) (imageRecipe, error) {
	if !imageDigest(s.Create.Image) {
		return imageRecipe{}, errors.New("worker requires a pinned image identity")
	}
	file, err := l.openFile(l.images, s.Create.Image, unix.O_RDONLY, 0)
	if err != nil {
		return imageRecipe{}, err
	}
	defer func() { _ = file.Close() }()
	data, err := readImageRecipeFile(file)
	if err != nil {
		return imageRecipe{}, err
	}
	recipe, err := decodeImageRecipe(data, s.Create.Image)
	if err != nil {
		return imageRecipe{}, err
	}
	if recipe.GuestBuild != s.Create.Build || recipe.GuestAPI != s.Create.API {
		return imageRecipe{}, errors.New(
			"worker image guest build/API does not match the recorded machine",
		)
	}
	return recipe, nil
}

func (l *machineLaunch) openFile(
	dir *os.File,
	name string,
	flags int,
	mode uint32,
) (*os.File, error) {
	fd, err := unix.Openat(
		int(dir.Fd()),
		name,
		flags|unix.O_CLOEXEC|unix.O_NOFOLLOW|unix.O_NONBLOCK,
		mode,
	)
	if err != nil {
		return nil, err
	}
	file := os.NewFile(uintptr(fd), filepath.Join(dir.Name(), name))
	if err := checkAssetFile(file); err != nil {
		_ = file.Close()
		return nil, err
	}
	return file, nil
}

func (l *machineLaunch) checkDisks(ctx context.Context, s event.MachineState) error {
	var files []*os.File
	defer func() { closeLaunchFiles(files) }()
	for i, name := range []string{"root.ext4", "data.ext4"} {
		if err := ctx.Err(); err != nil {
			return err
		}
		file, err := l.openFile(l.disks, name, unix.O_RDWR, 0)
		if err != nil {
			return err
		}
		files = append(files, file)
		expected := []event.MachineFile{s.Storage.Root, s.Storage.Data}[i]
		if err := lockLaunchDisk(file, expected); err != nil {
			return err
		}
	}
	return ctx.Err()
}

func lockLaunchDisk(file *os.File, expected event.MachineFile) error {
	if err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
		return fmt.Errorf("worker disk is unavailable or still in use: %w", err)
	}
	var stat unix.Stat_t
	if err := unix.Fstat(int(file.Fd()), &stat); err != nil {
		return err
	}
	if (event.MachineFile{Device: stat.Dev, Inode: stat.Ino, Size: stat.Size}) != expected {
		return errors.New("worker retained disk identity changed; restore the original disk")
	}
	return nil
}

type launchRecipe struct {
	Schema                             uint32
	Machine, Store, Image              string
	Run                                event.MachineRun
	CPUs, MemoryMiB                    int
	Build                              string
	API                                uint32
	Root, Data                         event.MachineFile
	RootPath, DataPath, Directory, Log string
}

func (l *machineLaunch) configHash(s event.MachineState, run event.MachineRun) string {
	root, data := l.diskPaths()
	recipe := launchRecipe{
		1,
		s.Create.ID,
		s.Create.StoreID,
		s.Create.Image,
		run,
		s.Create.CPUs,
		s.Create.MemoryMiB,
		s.Create.Build,
		s.Create.API,
		s.Storage.Root,
		s.Storage.Data,
		root,
		data,
		l.runDirectory(run),
		filepath.Join(l.logs.Name(), run.ID+".log"),
	}
	bytes, _ := json.Marshal(recipe)
	return fmt.Sprintf("%x", sha256.Sum256(append(bytes, '\n')))
}

func (l *machineLaunch) prepare(
	ctx context.Context,
	s event.MachineState,
	operation string,
) (event.MachineStart, error) {
	if s.Phase != event.MachinePrepared && s.Phase != event.MachineIdle ||
		!event.ValidID(operation) ||
		s.Start.Run.Generation == math.MaxUint64 {
		return event.MachineStart{}, errors.New(
			"worker start requires a stopped machine and fresh operation",
		)
	}
	if err := l.checkState(s); err != nil {
		return event.MachineStart{}, err
	}
	if err := l.checkDirectories(); err != nil {
		return event.MachineStart{}, err
	}
	recipe, err := l.recipe(s)
	if err != nil {
		return event.MachineStart{}, err
	}
	assets, err := l.openAssets(ctx, recipe)
	if err != nil {
		return event.MachineStart{}, err
	}
	defer closeLaunchFiles(assets)
	if err := l.checkDisks(ctx, s); err != nil {
		return event.MachineStart{}, err
	}
	run := event.MachineRun{Generation: s.Start.Run.Generation + 1}
	run.ID = event.MachineRuntimeID(l.machine, run.Generation)
	dir := l.runDirectory(run)
	if len(filepath.Join(dir, "vsock_4294967295")) >= 108 {
		return event.MachineStart{}, errors.New(
			"worker runtime socket path is too long; use a shorter runtime root",
		)
	}
	var stat unix.Stat_t
	if err := unix.Fstatat(
		int(l.runs.Fd()),
		run.ID,
		&stat,
		unix.AT_SYMLINK_NOFOLLOW,
	); !errors.Is(
		err,
		unix.ENOENT,
	) {
		return event.MachineStart{}, errors.New(
			"worker runtime already exists or cannot be inspected; reconcile it before starting",
		)
	}
	return event.MachineStart{
		Run:       run,
		Operation: operation,
		Directory: dir,
		Config:    l.configHash(s, run),
	}, nil
}

func (l *machineLaunch) openAssets(ctx context.Context, r imageRecipe) ([]*os.File, error) {
	var files []*os.File
	for _, content := range []imageContent{r.VMM, r.Kernel} {
		file, err := l.assets.Open(ctx, content)
		if err != nil {
			closeLaunchFiles(files)
			return nil, err
		}
		files = append(files, file)
	}
	return files, nil
}

func closeLaunchFiles(files []*os.File) {
	for _, file := range files {
		_ = file.Close()
	}
}

// checkDirectories also proves pathname-based microvm calls see the pinned
// parents. The caller excludes concurrent renames by trusted same-UID code.
func (l *machineLaunch) checkDirectories() error {
	for _, expected := range l.directories {
		if err := checkLaunchDirectory(expected); err != nil {
			return err
		}
	}
	return nil
}

func checkLaunchDirectory(expected *os.File) error {
	actual, err := os.OpenFile(
		expected.Name(),
		unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW|unix.O_CLOEXEC,
		0,
	)
	if err != nil {
		return err
	}
	defer func() { _ = actual.Close() }()
	return matchLaunchDirectory(expected, actual)
}

func matchLaunchDirectory(expected, actual *os.File) error {
	if err := checkAssetDirectory(actual); err != nil {
		return err
	}
	a, err := expected.Stat()
	if err != nil {
		return err
	}
	b, err := actual.Stat()
	if err != nil {
		return err
	}
	if !os.SameFile(a, b) {
		return errors.New("worker private directory was replaced; restore the prepared allocation")
	}
	return nil
}

func (l *machineLaunch) start(ctx context.Context, s event.MachineState) (*microvm.Runtime, error) {
	if s.Phase != event.MachineStarting || !event.ValidID(s.Start.Operation) ||
		s.Start.Run.Generation == 0 ||
		s.Start.Run.ID != event.MachineRuntimeID(l.machine, s.Start.Run.Generation) ||
		s.Start.Directory != l.runDirectory(s.Start.Run) ||
		s.Start.Config != l.configHash(s, s.Start.Run) {
		return nil, errors.New("worker launch does not match its durable start configuration")
	}
	if err := l.checkState(s); err != nil {
		return nil, err
	}
	if err := l.checkDirectories(); err != nil {
		return nil, err
	}
	recipe, err := l.recipe(s)
	if err != nil {
		return nil, err
	}
	files, err := l.openAssets(ctx, recipe)
	if err != nil {
		return nil, err
	}
	defer closeLaunchFiles(files)
	if err := l.checkDisks(ctx, s); err != nil {
		return nil, err
	}
	// hashing can be slow; recheck pathname associations at the launch boundary.
	if err := l.checkDirectories(); err != nil {
		return nil, err
	}
	log, err := l.openFile(
		l.logs,
		s.Start.Run.ID+".log",
		unix.O_WRONLY|unix.O_APPEND|unix.O_CREAT|unix.O_EXCL,
		0o600,
	)
	if err != nil {
		return nil, err
	}
	defer func() { _ = log.Close() }()
	root, data := l.diskPaths()
	config := microvm.Config{
		ID:         s.Start.Run.ID,
		Executable: filepath.Join(l.assets.directory.Name(), recipe.VMM.SHA256),
		Kernel:     filepath.Join(l.assets.directory.Name(), recipe.Kernel.SHA256),
		RootDisk:   root,
		DataDisk:   data,
		RuntimeDir: s.Start.Directory,
		CPUs:       s.Create.CPUs,
		MemoryMiB:  s.Create.MemoryMiB,
		Log:        log,
	}
	prepared := microvm.Prepared{
		Executable:     files[0],
		ExecutableSize: recipe.VMM.Bytes,
		Kernel:         files[1],
		KernelSize:     recipe.Kernel.Bytes,
		Root:           launchIdentity(s.Storage.Root),
		Data:           launchIdentity(s.Storage.Data),
	}
	return microvm.StartPrepared(ctx, config, prepared)
}

func launchIdentity(file event.MachineFile) microvm.FileIdentity {
	return microvm.FileIdentity{Device: file.Device, Inode: file.Inode, Size: file.Size}
}

func (l *machineLaunch) verifyStopped(ctx context.Context, s event.MachineState) error {
	if err := l.checkState(s); err != nil {
		return err
	}
	// stopping is independent of image-cache availability.
	if err := checkLaunchDirectory(l.disks); err != nil {
		return err
	}
	return l.checkDisks(ctx, s)
}
