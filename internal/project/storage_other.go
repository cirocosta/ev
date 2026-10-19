//go:build !darwin && !linux

package project

import "errors"

func cloneRegular(src, dst *unixDir, name string) (bool, error) { return false, nil }
func publishDirectory(from, to string) error {
	return errors.New(
		"managed volume publication requires no-replace rename support on this platform",
	)
}
