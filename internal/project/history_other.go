//go:build !darwin

package project

import (
	"context"
	"path/filepath"
)

func cloneHistory(ctx context.Context, cache, stage string) error {
	_, err := fixedGit(ctx, filepath.Dir(stage),
		"clone", "--quiet", "--no-checkout", "--no-hardlinks", "--template=", "--", cache, stage)
	return err
}
