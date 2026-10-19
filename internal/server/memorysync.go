package server

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
)

const (
	// syncEvery is how often a server pulls the project facts of its
	// peers; a digest per peer is all it costs when nothing changed.
	syncEvery = time.Minute
	// syncStart is how long after the start the first pull waits, while
	// the tailnet listener comes up.
	syncStart = 10 * time.Second
	// syncTimeout bounds one request to a peer.
	syncTimeout = 10 * time.Second
	// maxSyncBody bounds what one peer may send.
	maxSyncBody = 16 << 20
)

// Digests answers GET /v1/memory/digest: a digest of each project's
// versions, by project key.
type Digests struct {
	Projects map[string]memory.Digest `json:"projects"`
}

// Versions answers GET /v1/memory/versions: every version of a project.
type Versions struct {
	Versions []event.Version `json:"versions"`
}

func (h *handler) memoryDigest(w http.ResponseWriter, r *http.Request) {
	if store, _, ok := h.store(w, r); ok {
		reply(w, Digests{Projects: store.Digests()})
	}
}

func (h *handler) memoryVersions(w http.ResponseWriter, r *http.Request) {
	store, _, ok := h.store(w, r)
	if !ok {
		return
	}
	versions := store.ProjectVersions(r.URL.Query().Get("project"))
	if versions == nil {
		versions = []event.Version{}
	}
	reply(w, Versions{Versions: versions})
}

// memorySync pulls the project facts of the other servers of the
// tailnet: each server pulls from every peer, so all converge, and a
// machine that was asleep catches up when it wakes.
type memorySync struct {
	store  *memory.Store
	peers  func(context.Context) ([]Machine, error)
	client *http.Client
	report func(error)
	// fetched holds, by peer and project, the peer's digest when this
	// server last fetched that project, so that a project whose digests
	// stay apart, such as one with versions this server refuses, is not
	// fetched again until the peer's versions change.
	fetched map[string]memory.Digest
}

// run pulls soon after the server starts, so a machine that slept
// catches up at once, then every syncEvery.
func (m *memorySync) run(ctx context.Context) {
	wait := time.NewTimer(syncStart)
	defer wait.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-wait.C:
			m.once(ctx)
			wait.Reset(syncEvery)
		}
	}
}

// once pulls from every peer whose server answered discovery.
func (m *memorySync) once(ctx context.Context) {
	machines, err := m.peers(ctx)
	if err != nil {
		return
	}
	for _, peer := range machines {
		if peer.Self || peer.URL == "" {
			continue
		}
		err := m.pull(ctx, peer.URL)
		if err != nil && !errors.Is(err, errNoMemory) && ctx.Err() == nil && m.report != nil {
			m.report(fmt.Errorf("memory sync with %s: %w", peer.Name, err))
		}
	}
}

// pull merges the versions of each project whose digest differs here.
func (m *memorySync) pull(ctx context.Context, base string) error {
	var theirs Digests
	if err := m.get(ctx, base+"/v1/memory/digest", &theirs); err != nil {
		return err
	}
	ours := m.store.Digests()
	if m.fetched == nil {
		m.fetched = make(map[string]memory.Digest)
	}
	for key, digest := range theirs.Projects {
		seen := base + " " + key
		if ours[key] == digest || m.fetched[seen] == digest {
			continue
		}
		var versions Versions
		if err := m.get(
			ctx,
			base+"/v1/memory/versions?project="+url.QueryEscape(key),
			&versions,
		); err != nil {
			return err
		}
		if _, err := m.store.Merge(versions.Versions); err != nil {
			return err
		}
		m.fetched[seen] = digest
	}
	return nil
}

// errNoMemory reports a peer whose server keeps no memory, or predates
// it; there is nothing to pull.
var errNoMemory = errors.New("no memory there")

func (m *memorySync) get(ctx context.Context, address string, v any) error {
	ctx, cancel := context.WithTimeout(ctx, syncTimeout)
	defer cancel()
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, address, nil)
	if err != nil {
		return err
	}
	request.Header.Set(HeaderClient, "memory-sync/"+m.store.Machine)
	response, err := m.client.Do(request)
	if err != nil {
		return err
	}
	defer func() { _ = response.Body.Close() }()
	switch {
	case response.StatusCode == http.StatusNotFound:
		return errNoMemory
	case response.StatusCode != http.StatusOK:
		return fmt.Errorf("status %d", response.StatusCode)
	}
	return json.NewDecoder(http.MaxBytesReader(nil, response.Body, maxSyncBody)).Decode(v)
}
