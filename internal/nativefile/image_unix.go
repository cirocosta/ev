//go:build darwin || linux

package nativefile

import (
	"errors"
	"io"
	"net/http"
	"os"
	"syscall"
)

// Image reads bounded encoded raster bytes without interpreting text or SVG.
func (h *Handle) Image() ([]byte, error) {
	f, err := h.open()
	if err != nil {
		return nil, err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > MaxImageSize ||
		info.Mode()&(os.ModeSetuid|os.ModeSetgid|os.ModeSticky) != 0 {
		return nil, errors.New("open a regular raster image of at most 8 MiB")
	}
	if info.Sys().(*syscall.Stat_t).Nlink != 1 {
		return nil, errors.New("open an image with no hard links")
	}
	return readImageData(f)
}

func readImageData(f *os.File) ([]byte, error) {
	data, err := io.ReadAll(io.LimitReader(f, MaxImageSize+1))
	if err != nil {
		return nil, err
	}
	if len(data) > MaxImageSize {
		return nil, errors.New("open an image of at most 8 MiB")
	}
	switch http.DetectContentType(data) {
	case "image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/x-icon":
		return data, nil
	default:
		return nil, errors.New("open a PNG, JPEG, GIF, WebP, BMP, or ICO raster image")
	}
}
