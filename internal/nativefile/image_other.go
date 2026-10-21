//go:build !darwin && !linux

package nativefile

import "errors"

// Image refuses platforms without descriptor-rooted nofollow traversal.
func (*Handle) Image() ([]byte, error) {
	return nil, errors.New("native image reads require macOS or Linux")
}
