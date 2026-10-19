//go:build !darwin && !linux

package nativefile

import "errors"

// Handle is unsupported on platforms without descriptor-rooted nofollow traversal.
type Handle struct{}

// Open refuses platforms where file safety cannot be guaranteed.
func Open(_, _ string) (*Handle, error) {
	return nil, errors.New("native file editing requires macOS or Linux")
}

// Close releases a handle.
func (*Handle) Close() {}

// Read refuses unsupported platforms.
func (*Handle) Read() (File, error) {
	return File{}, errors.New("native file editing requires macOS or Linux")
}

// Save refuses unsupported platforms without writing.
func (*Handle) Save(File) (File, File, bool, error) {
	return File{}, File{}, false, errors.New("native file editing requires macOS or Linux")
}
