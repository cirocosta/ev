//go:build !darwin && !linux

package project

import "errors"

func renameNoReplace(string, string) error {
	return errors.New(
		"managed workspace publication requires no-replace rename support on this platform",
	)
}
