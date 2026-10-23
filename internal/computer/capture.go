package computer

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"image/png"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"time"
)

const maxImage = 8 << 20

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

// cleanPNG checks allocation bounds before decode and re-encodes only pixels,
// dropping capture metadata such as window titles, paths and timestamps.
func cleanPNG(data []byte) ([]byte, int, int, error) {
	if len(data) > maxImage {
		return nil, 0, 0, errors.New("window image exceeds 8 MiB; resize the window")
	}
	cfg, err := png.DecodeConfig(bytes.NewReader(data))
	if err != nil {
		return nil, 0, 0, fmt.Errorf("invalid window PNG: %w", err)
	}
	if cfg.Width < 1 || cfg.Height < 1 || cfg.Width > 8192 || cfg.Height > 8192 ||
		int64(cfg.Width)*int64(cfg.Height) > 16<<20 {
		return nil, 0, 0, errors.New(
			"window image exceeds 8192 pixels per dimension or 16 megapixels; resize the window",
		)
	}
	img, err := png.Decode(bytes.NewReader(data))
	if err != nil {
		return nil, 0, 0, err
	}
	var out bytes.Buffer
	if err := png.Encode(&out, img); err != nil {
		return nil, 0, 0, err
	}
	if out.Len() > maxImage {
		return nil, 0, 0, errors.New("clean window image exceeds 8 MiB; resize the window")
	}
	return out.Bytes(), cfg.Width, cfg.Height, nil
}
