package project

import (
	"bufio"
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/unix"
)

// unixDir pins every traversed directory; child opens never follow symlinks.
type unixDir struct{ fd int }

func openDirectory(path string) (*unixDir, error) {
	absolute, err := filepath.Abs(path)
	if err != nil {
		return nil, err
	}
	fd, err := unix.Open("/", unix.O_RDONLY|unix.O_DIRECTORY|unix.O_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	d := &unixDir{fd}
	for _, name := range strings.Split(strings.TrimPrefix(absolute, "/"), "/") {
		if name == "" {
			continue
		}
		next, err := d.child(name)
		d.close()
		if err != nil {
			return nil, err
		}
		d = next
	}
	return d, nil
}
func (d *unixDir) close() { _ = unix.Close(d.fd) }
func (d *unixDir) child(name string) (*unixDir, error) {
	fd, err := unix.Openat(
		d.fd,
		name,
		unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW|unix.O_CLOEXEC,
		0,
	)
	if err != nil {
		return nil, err
	}
	return &unixDir{fd}, nil
}

func (d *unixDir) entries() ([]os.DirEntry, error) {
	fd, err := unix.Openat(d.fd, ".", unix.O_RDONLY|unix.O_DIRECTORY|unix.O_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	f := os.NewFile(uintptr(fd), "directory")
	defer func() { _ = f.Close() }()
	return f.ReadDir(-1)
}

type entryInfo struct {
	mode os.FileMode
	size int64
}

func (i entryInfo) IsDir() bool       { return i.mode.IsDir() }
func (i entryInfo) Mode() os.FileMode { return i.mode }
func (i entryInfo) Size() int64       { return i.size }
func (d *unixDir) info(name string) (entryInfo, error) {
	var stat unix.Stat_t
	if err := unix.Fstatat(d.fd, name, &stat, unix.AT_SYMLINK_NOFOLLOW); err != nil {
		return entryInfo{}, err
	}
	mode := os.FileMode(stat.Mode & 0o777)
	switch stat.Mode & unix.S_IFMT {
	case unix.S_IFDIR:
		mode |= os.ModeDir
	case unix.S_IFLNK:
		mode |= os.ModeSymlink
	case unix.S_IFREG:
	default:
		mode |= os.ModeIrregular
	}
	return entryInfo{mode, stat.Size}, nil
}

func syncDirectory(path string) error {
	d, err := openDirectory(path)
	if err != nil {
		return err
	}
	defer d.close()
	return unix.Fsync(d.fd)
}

func (p *Provisioner) barrier(phase string) error {
	if p.checkpoint != nil {
		return p.checkpoint(phase)
	}
	return nil
}

// syncTree does not follow working symlinks; admin symlinks are refused.
func syncTree(ctx context.Context, path string) error {
	d, err := openDirectory(path)
	if err != nil {
		return err
	}
	defer d.close()
	return syncContents(ctx, d, 0, false)
}

func syncContents(ctx context.Context, d *unixDir, depth int, admin bool) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if depth > 256 {
		return errors.New("managed tree depth exceeds limit")
	}
	entries, err := d.entries()
	if err != nil {
		return err
	}
	for _, e := range entries {
		if err := syncEntry(ctx, d, e, depth, admin); err != nil {
			return err
		}
	}
	return unix.Fsync(d.fd)
}

func syncEntry(ctx context.Context, d *unixDir, e os.DirEntry, depth int, admin bool) error {
	info, err := d.info(e.Name())
	if err != nil {
		return err
	}
	if info.IsDir() {
		child, err := d.child(e.Name())
		if err != nil {
			return err
		}
		defer child.close()
		return syncContents(ctx, child, depth+1, admin || e.Name() == ".git")
	}
	if info.Mode()&os.ModeSymlink != 0 && !admin {
		return nil
	}
	if !info.Mode().IsRegular() {
		return errors.New("unsafe managed tree entry")
	}
	fd, err := unix.Openat(
		d.fd,
		e.Name(),
		unix.O_RDONLY|unix.O_NOFOLLOW|unix.O_NONBLOCK|unix.O_CLOEXEC,
		0,
	)
	if err != nil {
		return err
	}
	defer func() { _ = unix.Close(fd) }()
	return unix.Fsync(fd)
}

type copyBudget struct {
	entries int
	bytes   int64
	cloned  int
	copied  int
}

func (p *Provisioner) copyTree(ctx context.Context, src, dst string) (copyBudget, error) {
	var budget copyBudget
	from, err := openDirectory(src)
	if err != nil {
		return budget, err
	}
	defer from.close()
	to, err := openDirectory(dst)
	if err != nil {
		return budget, err
	}
	defer to.close()
	err = p.copyContents(ctx, from, to, &budget, 0, false)
	return budget, err
}

func (p *Provisioner) copyContents(
	ctx context.Context,
	from, to *unixDir,
	b *copyBudget,
	depth int,
	admin bool,
) error {
	if depth > 256 {
		return errors.New("copy depth exceeds limit")
	}
	entries, err := from.entries()
	if err != nil {
		return err
	}
	for _, e := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		b.entries++
		if b.entries > 1000000 {
			return errors.New("copy entry limit exceeded")
		}
		if err := p.copyEntry(ctx, from, to, e, b, depth, admin); err != nil {
			return err
		}
	}
	return nil
}

func (p *Provisioner) copyEntry(
	ctx context.Context,
	from, to *unixDir,
	e os.DirEntry,
	b *copyBudget,
	depth int,
	admin bool,
) error {
	info, err := from.info(e.Name())
	if err != nil {
		return err
	}
	switch {
	case info.IsDir():
		return p.copyDirectory(ctx, from, to, e.Name(), b, depth, admin)
	case info.Mode().IsRegular():
		b.bytes += info.Size()
		if b.bytes > 20<<30 {
			return errors.New("copy byte limit exceeded")
		}
		return p.copyRegular(ctx, from, to, e.Name(), info.Mode().Perm(), b)
	case info.Mode()&os.ModeSymlink != 0 && !admin:
		return copySymlink(from, to, e.Name())
	default:
		return errors.New("unsupported managed tree entry")
	}
}

func (p *Provisioner) copyDirectory(
	ctx context.Context,
	from, to *unixDir,
	name string,
	b *copyBudget,
	depth int,
	admin bool,
) error {
	if err := unix.Mkdirat(to.fd, name, 0o700); err != nil {
		return err
	}
	a, err := from.child(name)
	if err != nil {
		return err
	}
	defer a.close()
	z, err := to.child(name)
	if err != nil {
		return err
	}
	defer z.close()
	return p.copyContents(ctx, a, z, b, depth+1, admin || name == ".git")
}

func readSymlink(d *unixDir, name string) (string, error) {
	text := make([]byte, 4096)
	n, err := unix.Readlinkat(d.fd, name, text)
	if err != nil {
		return "", err
	}
	if n == len(text) {
		return "", errors.New("symlink exceeds limit")
	}
	return string(text[:n]), nil
}

func copySymlink(from, to *unixDir, name string) error {
	text, err := readSymlink(from, name)
	if err != nil {
		return err
	}
	return unix.Symlinkat(text, to.fd, name)
}

func (p *Provisioner) copyRegular(
	ctx context.Context,
	from, to *unixDir,
	name string,
	mode os.FileMode,
	b *copyBudget,
) error {
	if !p.copyOnly {
		cloned, err := cloneRegular(from, to, name)
		if err != nil {
			return err
		}
		if cloned {
			b.cloned++
			return nil
		}
	}
	src, err := openRegularAt(from, name, unix.O_RDONLY, 0)
	if err != nil {
		return err
	}
	defer func() { _ = src.Close() }()
	dst, err := openRegularAt(to, name, unix.O_WRONLY|unix.O_CREAT|unix.O_EXCL, uint32(mode))
	if err != nil {
		return err
	}
	defer func() { _ = dst.Close() }()
	if err := dst.Chmod(mode); err != nil {
		return err
	}
	b.copied++
	return copyBytes(ctx, dst, src)
}

func openRegularAt(d *unixDir, name string, flags int, mode uint32) (*os.File, error) {
	fd, err := unix.Openat(d.fd, name, flags|unix.O_NOFOLLOW|unix.O_NONBLOCK|unix.O_CLOEXEC, mode)
	if err != nil {
		return nil, err
	}
	f := os.NewFile(uintptr(fd), name)
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		_ = f.Close()
		return nil, errors.New("managed file is not regular")
	}
	return f, nil
}

type contextReader struct {
	ctx       context.Context
	source    io.Reader
	remaining int64
}

func (r *contextReader) Read(data []byte) (int, error) {
	if err := r.ctx.Err(); err != nil {
		return 0, err
	}
	n, err := r.source.Read(data)
	r.remaining -= int64(n)
	if r.remaining < 0 {
		return 0, errors.New("file exceeds copy limit")
	}
	return n, err
}

func copyBytes(ctx context.Context, dst io.Writer, src io.Reader) error {
	_, err := io.CopyBuffer(dst, &contextReader{ctx, src, 20 << 30}, make([]byte, 128<<10))
	return err
}

func safeAdmin(ctx context.Context, path string) error {
	d, err := openDirectory(path)
	if err != nil {
		return err
	}
	defer d.close()
	b := &copyBudget{}
	return inspectAdmin(ctx, d, b, 0, "")
}

func inspectAdmin(ctx context.Context, d *unixDir, b *copyBudget, depth int, prefix string) error {
	if depth > 256 {
		return errors.New("git administration depth exceeds limit")
	}
	entries, err := d.entries()
	if err != nil {
		return err
	}
	for _, e := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		b.entries++
		if b.entries > 1000000 {
			return errors.New("git administration entry limit exceeded")
		}
		if err := inspectAdminEntry(ctx, d, e.Name(), b, depth, prefix); err != nil {
			return err
		}
	}
	return nil
}

func inspectAdminEntry(
	ctx context.Context,
	d *unixDir,
	name string,
	b *copyBudget,
	depth int,
	prefix string,
) error {
	relative := filepath.Join(prefix, name)
	if forbiddenAdmin(relative) {
		return errors.New("shared or partial Git administration is unsupported")
	}
	info, err := d.info(name)
	if err != nil {
		return err
	}
	if info.IsDir() {
		child, err := d.child(name)
		if err != nil {
			return err
		}
		defer child.close()
		return inspectAdmin(ctx, child, b, depth+1, relative)
	}
	if !info.Mode().IsRegular() {
		return errors.New("nonregular Git administration")
	}
	if relative == "packed-refs" {
		return inspectPackedRefs(ctx, d)
	}
	return nil
}

func inspectPackedRefs(ctx context.Context, d *unixDir) error {
	f, err := openRegularAt(d, "packed-refs", unix.O_RDONLY, 0)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	scan := bufio.NewScanner(&contextReader{ctx, f, 64 << 20})
	for scan.Scan() {
		_, ref, found := strings.Cut(scan.Text(), " ")
		if found && strings.HasPrefix(ref, "refs/replace/") {
			return errors.New("git replacement refs are unsupported")
		}
	}
	return scan.Err()
}

func forbiddenAdmin(path string) bool {
	switch filepath.ToSlash(path) {
	case "commondir",
		"gitdir",
		"shallow",
		"info/grafts",
		"objects/info/alternates",
		"objects/info/http-alternates",
		"refs/replace":
		return true
	}
	return filepath.ToSlash(filepath.Dir(path)) == "objects/pack" &&
		strings.HasSuffix(path, ".promisor")
}

func (p *Provisioner) syncPublished(ctx context.Context, path string) error {
	if err := syncTree(ctx, path); err != nil {
		return err
	}
	if err := syncDirectory(filepath.Join(p.root, "staging")); err != nil && !os.IsNotExist(err) {
		return err
	}
	return syncDirectory(filepath.Dir(path))
}

func (p *Provisioner) syncAcquisitionContents(ctx context.Context, path string) error {
	d, err := openDirectory(path)
	if err != nil {
		return err
	}
	defer d.close()
	entries, err := d.entries()
	if err != nil {
		return err
	}
	for _, e := range entries {
		if err := p.barrier("acquisition-sync-" + e.Name()); err != nil {
			return err
		}
		if err := syncEntry(ctx, d, e, 0, true); err != nil {
			return err
		}
	}
	if err := p.barrier("acquisition-sync-repository"); err != nil {
		return err
	}
	return unix.Fsync(d.fd)
}
