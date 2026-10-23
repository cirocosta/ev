package computer

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"time"
)

func captureWindow(ctx context.Context, w Window) (data []byte, err error) {
	dir, err := os.MkdirTemp("", "ev-computer-")
	if err != nil {
		return nil, err
	}
	defer func() { err = errors.Join(err, os.RemoveAll(dir)) }()
	path := filepath.Join(dir, "window.png")
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	// no shadow or attached windows: pixels cover only the selected window frame.
	cmd := exec.CommandContext(
		ctx,
		"/usr/sbin/screencapture",
		"-x",
		"-o",
		"-a",
		"-t",
		"png",
		"-l",
		strconv.FormatUint(uint64(w.ID), 10),
		path,
	)
	cmd.Dir = dir
	cmd.Env = []string{"PATH=/usr/bin:/bin:/usr/sbin:/sbin", "HOME=" + dir, "TMPDIR=" + dir}
	if out, err := cmd.CombinedOutput(); err != nil {
		return nil, fmt.Errorf(
			"window capture failed; check Screen Recording access and the active GUI session: %w (%s)",
			err,
			boundedDiagnostic(out),
		)
	}
	info, err := os.Stat(path)
	if err != nil {
		return nil, err
	}
	if info.Size() > maxImage {
		return nil, errors.New("window image exceeds 8 MiB; resize the window before capture")
	}
	return os.ReadFile(path)
}

func boundedDiagnostic(data []byte) string {
	if len(data) > 2048 {
		data = data[:2048]
	}
	return string(data)
}
