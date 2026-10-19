package project

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
)

// emptyOwner lives outside the volume; its inode binding detects replacement
// without putting a marker in the user's directory. The log remains authority.
type emptyOwner struct {
	ID      string `json:"id"`
	Request string `json:"request"`
	Device  uint64 `json:"device"`
	Inode   uint64 `json:"inode"`
}

func (p *Provisioner) emptyBinding(w *event.WorkspaceIntent) error {
	path, err := p.Path(w.ID)
	if err != nil || path != w.Path || w.Alias != "" || w.Endpoint != "" || w.EndpointHash != "" ||
		w.Repository != "" ||
		w.BaseRef != "" ||
		w.Branch != "" ||
		len(w.RequestHash) != 64 {
		return errors.New("empty workspace binding changed; inspect manually")
	}
	for _, name := range []string{"workspaces", "staging", "empty-owners"} {
		if err := privateDirectory(filepath.Join(p.root, name)); err != nil {
			return err
		}
	}
	return nil
}

func (p *Provisioner) emptyOwnerPath(w *event.WorkspaceIntent) string {
	return filepath.Join(p.root, "empty-owners", w.ID+".json")
}

func emptyIdentity(path string) (uint64, uint64, error) {
	if err := plainDirectory(path); err != nil {
		return 0, 0, err
	}
	info, err := os.Lstat(path)
	if err != nil {
		return 0, 0, err
	}
	st := info.Sys().(*syscall.Stat_t)
	return uint64(st.Dev), uint64(st.Ino), nil
}

func (p *Provisioner) verifyEmpty(w *event.WorkspaceIntent) error {
	if err := p.emptyBinding(w); err != nil {
		return err
	}
	dev, ino, err := emptyIdentity(w.Path)
	if err != nil {
		return err
	}
	f, err := os.OpenFile(p.emptyOwnerPath(w), os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		return errors.New("empty ownership record is not regular")
	}
	var o emptyOwner
	if err := json.NewDecoder(io.LimitReader(f, 64<<10)).Decode(&o); err != nil {
		return err
	}
	if o.ID != w.ID || o.Request != w.RequestHash || o.Device != dev || o.Inode != ino {
		return errors.New("empty workspace ownership changed; inspect manually")
	}
	return nil
}

func (p *Provisioner) checkoutEmpty(ctx context.Context, w *event.WorkspaceIntent) error {
	if err := p.emptyBinding(w); err != nil {
		return err
	}
	stage := filepath.Join(p.root, "staging", "workspace-"+w.ID)
	unlock, err := p.lock(ctx, stage+".lock")
	if err != nil {
		return err
	}
	defer unlock()
	if published, err := p.published(w, ""); published || err != nil {
		return err
	}
	if err := freshStage(stage); err != nil {
		return err
	}
	if err := p.recordEmptyOwner(w, stage); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	return p.publish(stage, w.Path)
}

func (p *Provisioner) recordEmptyOwner(w *event.WorkspaceIntent, stage string) error {
	dev, ino, err := emptyIdentity(stage)
	if err != nil {
		return err
	}
	data, err := json.Marshal(emptyOwner{ID: w.ID, Request: w.RequestHash, Device: dev, Inode: ino})
	if err != nil {
		return err
	}
	// publish the proof durably before the directory can become visible.
	f, err := os.CreateTemp(filepath.Dir(p.emptyOwnerPath(w)), ".pending-")
	if err != nil {
		return err
	}
	name := f.Name()
	defer func() { _ = os.Remove(name) }()
	_, err = f.Write(data)
	err = errors.Join(err, f.Sync(), f.Close())
	if err != nil {
		return err
	}
	if err := os.Rename(name, p.emptyOwnerPath(w)); err != nil {
		return err
	}
	return syncPath(filepath.Dir(p.emptyOwnerPath(w)))
}
