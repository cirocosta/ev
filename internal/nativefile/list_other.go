//go:build !darwin && !linux

package nativefile

import "errors"

// List refuses platforms without descriptor-rooted nofollow traversal.
func List(_, _ string) (DirectoryListing, error) {
	return DirectoryListing{}, errors.New("native directory listing requires macOS or Linux")
}
