// Package nativefile implements bounded, descriptor-rooted human file saves.
package nativefile

import "errors"

// MaxSize bounds native editor content in bytes.
const MaxSize = 1 << 20

// MaxImageSize bounds encoded image bytes, before decoding.
const MaxImageSize = 8 << 20

// ErrConflict rejects a stale content or identity token.
var ErrConflict = errors.New("the file changed since it was opened; reload before saving")

// File is an existing UTF-8 file and an opaque version token.
type File struct {
	Path    string `json:"path"`
	Content string `json:"content"`
	Version string `json:"version"`
}
