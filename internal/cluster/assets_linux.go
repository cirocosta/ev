package cluster

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"time"

	"golang.org/x/sys/unix"
)

// imageAssets owns a private, pinned directory. Callers close each returned
// verified file. Close must not run concurrently with other methods. Published
// inodes are immutable by convention among cooperating processes of this user;
// retained handles prevent pathname substitution, not writes by that same user.
// Published blobs use mode 0500 so the pinned VMM descriptor is executable;
// kernel and root blobs use the same private, nonwritable cache policy.
type imageAssets struct {
	directory *os.File
	client    *http.Client
}

func openImageAssets(dir string) (*imageAssets, error) {
	fd, err := unix.Open(dir, unix.O_RDONLY|unix.O_CLOEXEC|unix.O_DIRECTORY|unix.O_NOFOLLOW, 0)
	if err != nil {
		return nil, err
	}
	file := os.NewFile(uintptr(fd), dir)
	if err := checkAssetDirectory(file); err != nil {
		_ = file.Close()
		return nil, err
	}
	return &imageAssets{directory: file, client: &http.Client{
		Timeout:       2 * time.Minute,
		CheckRedirect: assetRedirect,
	}}, nil
}

func checkAssetDirectory(file *os.File) error {
	var stat unix.Stat_t
	if err := unix.Fstat(int(file.Fd()), &stat); err != nil {
		return err
	}
	if stat.Mode&unix.S_IFMT != unix.S_IFDIR || stat.Mode&0o077 != 0 ||
		stat.Uid != uint32(os.Geteuid()) {
		return errors.New("worker asset directory must be private and owned by this user")
	}
	return nil
}

func (a *imageAssets) Close() error { return a.directory.Close() }

func checkAssetContent(content imageContent) error {
	if !imageDigest(content.SHA256) || content.Bytes <= 0 || content.Bytes > 64<<30 {
		return errors.New("worker asset requires a bounded size and SHA-256 identity")
	}
	return nil
}

// Open verifies and rewinds the same descriptor it returns. It has no repair,
// publication or network effects and does not establish preparation durability.
func (a *imageAssets) Open(ctx context.Context, content imageContent) (*os.File, error) {
	if err := checkAssetContent(content); err != nil {
		return nil, err
	}
	file, err := a.open(content.SHA256, unix.O_RDONLY, 0)
	if err != nil {
		return nil, err
	}
	if err := verifyAsset(ctx, file, content); err != nil {
		_ = file.Close()
		return nil, err
	}
	return file, nil
}

func (a *imageAssets) open(name string, flags int, mode uint32) (*os.File, error) {
	fd, err := unix.Openat(
		int(a.directory.Fd()),
		name,
		flags|unix.O_CLOEXEC|unix.O_NOFOLLOW|unix.O_NONBLOCK,
		mode,
	)
	if err != nil {
		return nil, err
	}
	file := os.NewFile(uintptr(fd), name)
	if err := checkAssetFile(file); err != nil {
		_ = file.Close()
		return nil, err
	}
	return file, nil
}

func checkAssetFile(file *os.File) error {
	var stat unix.Stat_t
	if err := unix.Fstat(int(file.Fd()), &stat); err != nil {
		return err
	}
	if stat.Mode&unix.S_IFMT != unix.S_IFREG || stat.Mode&0o077 != 0 ||
		stat.Uid != uint32(os.Geteuid()) ||
		stat.Nlink != 1 {
		return errors.New(
			"worker asset must be a private regular file owned by this user with one link",
		)
	}
	return nil
}

func verifyAsset(ctx context.Context, file *os.File, content imageContent) error {
	info, err := file.Stat()
	if err != nil {
		return err
	}
	if info.Mode().Perm() != 0o500 {
		return errors.New("worker asset must have private read-execute mode 0500")
	}
	if info.Size() != content.Bytes {
		return errors.New("worker asset size mismatch; restore the verified asset")
	}
	if err := copyAsset(ctx, io.Discard, file, content); err != nil {
		return err
	}
	_, err = file.Seek(0, io.SeekStart)
	return err
}

// Import prepares the exact bytes of an already opened local executable or
// image. The regular source stays caller-owned and its offset is not changed.
func (a *imageAssets) Import(
	ctx context.Context,
	content imageContent,
	source *os.File,
) (*os.File, error) {
	if err := checkAssetContent(content); err != nil {
		return nil, err
	}
	info, err := source.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() != content.Bytes {
		return nil, errors.New(
			"worker asset import requires an opened regular file of the pinned size",
		)
	}
	return a.prepare(ctx, content, func(target *os.File) error {
		return copyAsset(ctx, target, io.NewSectionReader(source, 0, content.Bytes+1), content)
	})
}

// Download is preparation only; sources are fixed by image recipe setup, never
// by status or untrusted machine discovery. Diagnostics omit URLs and bodies.
func (a *imageAssets) Download(
	ctx context.Context,
	content imageContent,
	source string,
) (*os.File, error) {
	if err := checkAssetContent(content); err != nil {
		return nil, err
	}
	parsed, err := url.Parse(source)
	if err != nil || !assetHTTPS(parsed) {
		return nil, errors.New("worker asset download requires a credential-free HTTPS source")
	}
	return a.prepare(ctx, content, func(target *os.File) error {
		return a.download(ctx, target, content, source)
	})
}

func assetHTTPS(source *url.URL) bool {
	return source != nil && source.Scheme == "https" && source.Hostname() != "" &&
		source.User == nil &&
		source.Fragment == ""
}

func assetRedirect(request *http.Request, via []*http.Request) error {
	if len(via) >= 5 || !assetHTTPS(request.URL) {
		return errors.New("worker asset redirect policy rejected the request")
	}
	original := via[0].URL
	if request.URL.Host == original.Host {
		return nil
	}
	if original.Host == "github.com" && request.URL.Host == "release-assets.githubusercontent.com" {
		return nil
	}
	return errors.New("worker asset redirect authority is not allowed")
}

func (a *imageAssets) download(
	ctx context.Context,
	target *os.File,
	content imageContent,
	source string,
) error {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, source, nil)
	if err != nil {
		return errors.New("worker asset request could not be prepared")
	}
	response, err := a.client.Do(request)
	if err != nil {
		return errors.Join(errors.New("worker asset download failed; retry preparation"), ctx.Err())
	}
	defer func() { _ = response.Body.Close() }()
	if response.StatusCode != http.StatusOK {
		return fmt.Errorf(
			"worker asset download returned HTTP %d; retry preparation",
			response.StatusCode,
		)
	}
	if response.ContentLength >= 0 && response.ContentLength != content.Bytes {
		return errors.New("worker asset response length differs from its pinned size")
	}
	return copyAsset(ctx, target, assetResponseReader{response.Body}, content)
}

func (a *imageAssets) prepare(
	ctx context.Context,
	content imageContent,
	fill func(*os.File) error,
) (*os.File, error) {
	lock, err := a.lock(ctx, content.SHA256)
	if err != nil {
		return nil, err
	}
	defer func() { _ = lock.Close() }()
	file, err := a.durable(ctx, content)
	if !errors.Is(err, os.ErrNotExist) {
		return file, err
	}
	stage, err := a.stage()
	if err != nil {
		return nil, err
	}
	defer func() {
		_ = stage.Close()
		_ = unix.Unlinkat(int(a.directory.Fd()), stage.Name(), 0)
	}()
	if err := fill(stage); err != nil {
		return nil, err
	}
	if err := stage.Chmod(0o500); err != nil {
		return nil, err
	}
	if err := stage.Sync(); err != nil {
		return nil, err
	}
	if err := a.publish(stage.Name(), content.SHA256); err != nil {
		return nil, err
	}
	return a.durable(ctx, content)
}

func (a *imageAssets) durable(ctx context.Context, content imageContent) (*os.File, error) {
	file, err := a.Open(ctx, content)
	if err != nil {
		return nil, err
	}
	if err := errors.Join(file.Sync(), a.directory.Sync()); err != nil {
		_ = file.Close()
		return nil, err
	}
	return file, nil
}

func (a *imageAssets) lock(ctx context.Context, digest string) (*os.File, error) {
	file, err := a.open(".lock-"+digest, unix.O_RDWR|unix.O_CREAT, 0o600)
	if err != nil {
		return nil, err
	}
	ticker := time.NewTicker(25 * time.Millisecond)
	defer ticker.Stop()
	if err := waitAssetLock(ctx, file, ticker.C); err != nil {
		_ = file.Close()
		return nil, err
	}
	// never unlink lock files: waiters must keep using the same inode.
	return file, nil
}

func waitAssetLock(ctx context.Context, file *os.File, ticks <-chan time.Time) error {
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB)
		if err == nil || !errors.Is(err, unix.EWOULDBLOCK) {
			return err
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-ticks:
		}
	}
}

func (a *imageAssets) stage() (*os.File, error) {
	var random [16]byte
	if _, err := rand.Read(random[:]); err != nil {
		return nil, err
	}
	return a.open(
		".asset-"+hex.EncodeToString(random[:]),
		unix.O_RDWR|unix.O_CREAT|unix.O_EXCL,
		0o600,
	)
}

func (a *imageAssets) publish(stage, digest string) error {
	fd := int(a.directory.Fd())
	err := unix.Renameat2(fd, stage, fd, digest, unix.RENAME_NOREPLACE)
	if errors.Is(err, unix.EEXIST) {
		return unix.Unlinkat(fd, stage, 0)
	}
	return err
}

// copyAsset bounds source reads to the exact pinned size plus one byte. Context
// is checked between chunks; HTTP owns cancellation of blocked response reads.
func copyAsset(
	ctx context.Context,
	target io.Writer,
	source io.Reader,
	content imageContent,
) error {
	hash := sha256.New()
	reader := &assetContextReader{ctx: ctx, source: io.LimitReader(source, content.Bytes+1)}
	n, err := io.Copy(io.MultiWriter(target, hash), reader)
	if err != nil {
		return errors.Join(fmt.Errorf("copy worker asset: %w", err), ctx.Err())
	}
	if n != content.Bytes || hex.EncodeToString(hash.Sum(nil)) != content.SHA256 {
		return errors.New("worker asset size or SHA-256 mismatch; restore the verified asset")
	}
	return ctx.Err()
}

type assetContextReader struct {
	ctx    context.Context
	source io.Reader
}

func (r *assetContextReader) Read(data []byte) (int, error) {
	if err := r.ctx.Err(); err != nil {
		return 0, err
	}
	return r.source.Read(data)
}

// assetResponseReader hides transport diagnostics that may include source URLs.
// Local write errors remain intact in copyAsset for actionable disk failures.
type assetResponseReader struct{ source io.Reader }

func (r assetResponseReader) Read(data []byte) (int, error) {
	n, err := r.source.Read(data)
	if err != nil && !errors.Is(err, io.EOF) {
		return n, errors.New("worker asset response read failed; retry preparation")
	}
	return n, err
}
