package computer

import (
	"bytes"
	"errors"
	"fmt"
	"image/png"
)

const maxImage = 8 << 20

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
