//go:build !darwin && !linux

package nativefile

import "errors"

// List refuses platforms without descriptor-rooted nofollow traversal.
func List(_, _ string, _ bool) (DirectoryListing, error) {
	return DirectoryListing{}, errNoListing
}

// Status refuses platforms without descriptor-rooted nofollow traversal.
func Status(_, _ string) (DirectoryStatus, error) {
	return DirectoryStatus{}, errNoListing
}

var errNoListing = errors.New("native directory listing requires macOS or Linux")
