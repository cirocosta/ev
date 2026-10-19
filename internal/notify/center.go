package notify

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
	"github.com/cirocosta/ev/internal/session"
)

const (
	// keep bounds the notifications a server remembers, newest first.
	keep = 200
	// keepFor drops notifications that did not change for this long.
	keepFor = 14 * 24 * time.Hour
	// keepDismissed bounds the dismissed states a server remembers.
	keepDismissed = 500
	// saveEvery is the least time between two writes of the file.
	saveEvery = time.Second
	// subscriberBuffer is how many frames a slow subscriber may fall
	// behind before it is dropped and has to reconnect.
	subscriberBuffer = 256
	// offlineAfter is how many discoveries in a row must miss a machine
	// before it counts as offline, so a slow answer is not news.
	offlineAfter = 2
)

// Sessions describes sessions without loading them.
type Sessions interface {
	Describe(id string) (session.Info, error)
}

// Center keeps the notifications of a server, derives them from what
// changes, and delivers each change to subscribers. Its methods are safe
// for concurrent use; Changed never blocks, so sessions may call it with
// their lock held.
type Center struct {
	// Sessions describes the sessions that changed.
	Sessions Sessions
	// Verdict returns a session's last Jev verdict, nil without one.
	Verdict func(session string) *event.Verdict
	// Label returns a session's label, nil without one.
	Label func(session string) *event.Label
	// Now returns the time; nil means time.Now.
	Now func() time.Time
	// Report receives errors no request sees, such as a failed save.
	Report func(error)

	path string

	mu        sync.Mutex
	items     map[string]*Notification
	dismissed map[string]string
	version   uint64
	saved     uint64
	subs      map[*Subscription]struct{}
	dirty     map[string]struct{}
	machines  map[string]*presence
	wake      chan struct{}
}

// presence follows one machine across discoveries.
type presence struct {
	online bool
	misses int
}

// file is what the center keeps on disk.
type file struct {
	Version       uint64            `json:"version"`
	Notifications []*Notification   `json:"notifications"`
	Dismissed     map[string]string `json:"dismissed,omitzero"`
}

// New returns a center that keeps its notifications in path, loading
// the ones a previous run left.
func New(path string) (*Center, error) {
	c := &Center{
		path:      path,
		items:     make(map[string]*Notification),
		dismissed: make(map[string]string),
		subs:      make(map[*Subscription]struct{}),
		dirty:     make(map[string]struct{}),
		machines:  make(map[string]*presence),
		wake:      make(chan struct{}, 1),
	}
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return c, nil
	}
	if err != nil {
		return nil, err
	}
	var saved file
	if err := json.Unmarshal(data, &saved); err != nil {
		// a damaged file costs the history, not the server.
		return c, nil
	}
	c.version, c.saved = saved.Version, saved.Version
	for _, n := range saved.Notifications {
		c.items[n.ID] = n
	}
	maps.Copy(c.dismissed, saved.Dismissed)
	return c, nil
}

func (c *Center) now() time.Time {
	if c.Now != nil {
		return c.Now()
	}
	return time.Now()
}

func (c *Center) report(err error) {
	if c.Report != nil && err != nil {
		c.Report(err)
	}
}

// Changed notes that a session changed; the center looks at it soon.
func (c *Center) Changed(id string) {
	c.mu.Lock()
	c.dirty[id] = struct{}{}
	c.mu.Unlock()
	select {
	case c.wake <- struct{}{}:
	default:
	}
}

// Run derives notifications from the sessions that changed and saves
// them, until ctx ends. It first looks again at every session it
// remembers, since their state may have moved while no server ran.
func (c *Center) Run(ctx context.Context) {
	c.mu.Lock()
	for _, n := range c.items {
		if n.Target.Session != "" {
			c.dirty[n.Target.Session] = struct{}{}
		}
	}
	c.mu.Unlock()
	saveTicker := time.NewTicker(saveEvery)
	defer saveTicker.Stop()
	for {
		c.Refresh()
		select {
		case <-ctx.Done():
			c.save()
			return
		case <-c.wake:
		case <-saveTicker.C:
			c.save()
		}
	}
}

// Refresh looks at every session that changed since it last looked.
func (c *Center) Refresh() {
	c.mu.Lock()
	dirty := slices.Sorted(maps.Keys(c.dirty))
	clear(c.dirty)
	c.mu.Unlock()
	for _, id := range dirty {
		c.refresh(id)
	}
}

// refresh derives the notifications of one session. It describes the
// session, and its parent for a subagent, before it takes the lock, so
// the lock is never held while a session's is taken.
func (c *Center) refresh(id string) {
	if c.Sessions == nil {
		return
	}
	info, err := c.Sessions.Describe(id)
	if errors.Is(err, session.ErrNotFound) {
		c.mu.Lock()
		c.setLocked(SessionSlot(id), nil)
		c.mu.Unlock()
		return
	}
	if err != nil {
		c.report(fmt.Errorf("notifications: %w", err))
		return
	}
	if c.Label != nil {
		info.Label = c.Label(id)
	}
	var verdict *event.Verdict
	if c.Verdict != nil {
		verdict = c.Verdict(id)
	}
	waiting := info.Parent != nil && c.parentRunning(info.Parent.Session)
	c.mu.Lock()
	defer c.mu.Unlock()
	slot := SessionSlot(id)
	next := FromSession(info, verdict, clone(c.items[slot]))
	c.setLocked(slot, c.target(next, info))
	if info.Parent != nil && !waiting {
		c.subagentLocked(info)
	}
}

// parentRunning reports whether a parent's turn still runs, and so
// waits for its subagents itself; a parent elsewhere counts as not.
func (c *Center) parentRunning(id string) bool {
	parent, err := c.Sessions.Describe(id)
	return err == nil && parent.Status != session.StatusIdle &&
		parent.Status != session.StatusClosed
}

func (c *Center) target(n *Notification, info session.Info) *Notification {
	if n != nil {
		n.Target = Target{Session: info.ID, Cwd: info.Cwd, Repo: info.Repo}
	}
	return n
}

// subagentLocked counts a subagent whose turn ended, when its parent no
// longer waits for it, in its parent's subagents slot.
func (c *Center) subagentLocked(info session.Info) {
	end := info.Ended
	if end == nil || info.Status != session.StatusIdle || end.Status == event.Interrupted ||
		info.Watchers > 0 {
		return
	}
	slot := SubagentSlot(info.Parent.Session)
	member := info.ID + "@" + endState(end)
	prev := clone(c.items[slot])
	if prev != nil && slices.Contains(prev.Members, member) {
		return
	}
	var members []string
	if prev != nil && !prev.Read {
		members = prev.Members
	}
	members = append(members, member)
	title := "Subagent finished"
	if end.Status == event.Failed {
		title = "Subagent failed"
	}
	if len(members) > 1 {
		title = fmt.Sprintf("%d subagents finished", len(members))
	}
	c.setLocked(slot, &Notification{
		Kind:    KindSubagents,
		Level:   LevelQuiet,
		Title:   title,
		Detail:  Title(info),
		State:   "subagents:" + strings.Join(members, ","),
		Members: members,
		Target:  Target{Session: info.Parent.Session, Machine: info.Parent.Machine},
	})
}

// Machines tells the center which machines discovery found with an ev
// server, by name; this machine is left out. A machine that was online
// and misses offlineAfter discoveries in a row went offline.
func (c *Center) Machines(online map[string]bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	for name, up := range online {
		if up {
			c.answeredLocked(name)
		}
	}
	for name, p := range c.machines {
		if online[name] {
			continue
		}
		p.misses++
		if p.online && p.misses == offlineAfter {
			p.online = false
			c.machineLocked(name, false)
		}
	}
}

// answeredLocked notes that a machine's server answered discovery.
func (c *Center) answeredLocked(name string) {
	p := c.machines[name]
	if p == nil {
		p = &presence{}
		c.machines[name] = p
	}
	if !p.online && p.misses >= offlineAfter {
		c.machineLocked(name, true)
	}
	p.online, p.misses = true, 0
}

func (c *Center) machineLocked(name string, online bool) {
	slot := MachineSlot(name)
	if online {
		// a machine that comes back only says so where it said it left.
		if c.items[slot] == nil {
			return
		}
		c.setLocked(slot, &Notification{
			Kind: KindMachine, Level: LevelNormal,
			Title:  name + " is back online",
			Detail: "Its ev server answers again",
			State:  "online:" + c.now().UTC().Format(time.RFC3339),
			Target: Target{Machine: name},
		})
		return
	}
	c.setLocked(slot, &Notification{
		Kind: KindMachine, Level: LevelImportant,
		Title:  name + " went offline",
		Detail: "Its ev server stopped answering; its sessions show as they were",
		State:  "offline:" + c.now().UTC().Format(time.RFC3339),
		Target: Target{Machine: name},
	})
}

// Proposals tells the center how many proposals of memory's
// consolidation are open, and the newest one's id, words, and where its
// cards show: a session, a project by Repo, or the machine; none empties
// the slot, and a newer proposal raises it again.
func (c *Center) Proposals(open int, newest, words string, target Target) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if open == 0 {
		c.setLocked(MemorySlot, nil)
		return
	}
	title := "1 memory proposal"
	if open > 1 {
		title = fmt.Sprintf("%d memory proposals", open)
	}
	c.setLocked(MemorySlot, &Notification{
		Kind:   KindMemory,
		Level:  LevelNormal,
		Title:  title,
		Detail: join("Consolidation suggests facts to forget or promote", oneLine(words, 160)),
		State:  "proposal:" + newest,
		Target: target,
		Actions: []Action{{
			ID: "open", Label: "Open", Effect: EffectOpen, Primary: true,
		}},
	})
}

// setLocked puts next in slot, or empties the slot when next is nil. A
// new state raises the notification again, unread; the same state with
// other words updates it quietly; a dismissed state stays away.
func (c *Center) setLocked(slot string, next *Notification) {
	prev := c.items[slot]
	if next != nil && c.dismissed[slot] == next.State {
		next = nil
	}
	if next == nil {
		if prev != nil {
			delete(c.items, slot)
			c.publishLocked(Frame{Type: FrameRemove, ID: slot})
		}
		return
	}
	next.ID = slot
	now := c.now()
	switch {
	case prev == nil:
		next.Created, next.Updated = now, now
		delete(c.dismissed, slot)
	case prev.State != next.State:
		next.Created, next.Updated = prev.Created, now
		next.Read, next.Done = false, ""
		delete(c.dismissed, slot)
	default:
		next.Created, next.Updated, next.Read = prev.Created, prev.Updated, prev.Read
		next.Done = cmp.Or(next.Done, prev.Done)
		if same(prev, next) {
			return
		}
	}
	c.version++
	next.Version = c.version
	c.items[slot] = next
	c.publishLocked(Frame{Type: FrameUpsert, Notification: clone(next)})
}

// same reports whether two notifications of one state say the same.
func same(a, b *Notification) bool {
	x, y := *a, *b
	x.Version, y.Version = 0, 0
	return reflect.DeepEqual(x, y)
}

func clone(n *Notification) *Notification {
	if n == nil {
		return nil
	}
	c := *n
	c.Actions = slices.Clone(n.Actions)
	c.Members = slices.Clone(n.Members)
	return &c
}

// List is every notification, the most recently updated first.
type List struct {
	Version       uint64          `json:"version"`
	Notifications []*Notification `json:"notifications"`
}

// List returns every notification, the most recently updated first.
func (c *Center) List() List {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.listLocked()
}

func (c *Center) listLocked() List {
	all := make([]*Notification, 0, len(c.items))
	for _, n := range c.items {
		all = append(all, clone(n))
	}
	slices.SortFunc(all, func(a, b *Notification) int {
		return cmp.Or(b.Updated.Compare(a.Updated), strings.Compare(a.ID, b.ID))
	})
	return List{Version: c.version, Notifications: all}
}

// Get returns one notification.
func (c *Center) Get(id string) (Notification, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	n, ok := c.items[id]
	if !ok {
		return Notification{}, false
	}
	return *clone(n), true
}

// ErrNotFound reports an unknown notification.
var ErrNotFound = errors.New("no such notification; it may have been answered or dismissed")

// Read marks notifications read: those of ids, or all of them.
func (c *Center) Read(ids []string, all bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if all {
		ids = slices.Collect(maps.Keys(c.items))
		slices.Sort(ids)
	}
	for _, id := range ids {
		n, ok := c.items[id]
		if !ok || n.Read {
			continue
		}
		next := clone(n)
		next.Read = true
		c.version++
		next.Version = c.version
		c.items[id] = next
		c.publishLocked(Frame{Type: FrameUpsert, Notification: clone(next)})
	}
}

// Dismiss removes a notification; its state does not raise it again.
func (c *Center) Dismiss(id string) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	n, ok := c.items[id]
	if !ok {
		return ErrNotFound
	}
	c.dismissed[id] = n.State
	c.setLocked(id, nil)
	return nil
}

// Resolve records that an action answered a notification: it is read,
// says what was done, and offers nothing more until its state moves.
func (c *Center) Resolve(id, done string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	n, ok := c.items[id]
	if !ok {
		return
	}
	next := clone(n)
	next.Read, next.Done, next.Actions = true, done, nil
	c.version++
	next.Version = c.version
	c.items[id] = next
	c.publishLocked(Frame{Type: FrameUpsert, Notification: clone(next)})
}

// save writes the notifications when they changed since the last save,
// dropping old ones beyond the bounds.
func (c *Center) save() {
	c.mu.Lock()
	if c.version == c.saved && len(c.items) <= keep {
		c.mu.Unlock()
		return
	}
	c.pruneLocked()
	list := c.listLocked()
	data, err := json.Marshal(file{
		Version: list.Version, Notifications: list.Notifications, Dismissed: c.dismissed,
	})
	c.saved = c.version
	c.mu.Unlock()
	if err != nil {
		c.report(err)
		return
	}
	if err := os.MkdirAll(filepath.Dir(c.path), 0o700); err != nil {
		c.report(err)
		return
	}
	c.report(fsutil.Replace(context.Background(), c.path, data))
}

func (c *Center) pruneLocked() {
	cutoff := c.now().Add(-keepFor)
	list := c.listLocked().Notifications
	for i, n := range list {
		if i >= keep || n.Updated.Before(cutoff) {
			delete(c.items, n.ID)
		}
	}
	if len(c.dismissed) > keepDismissed {
		for id := range c.dismissed {
			if _, ok := c.items[id]; !ok {
				delete(c.dismissed, id)
			}
		}
	}
}

// Frame types of a subscription.
const (
	FrameSnapshot = "snapshot"
	FrameUpsert   = "upsert"
	FrameRemove   = "remove"
	FramePing     = "ping"
)

// Frame is one change a subscriber hears of: a snapshot of all, one
// notification added or changed, or one removed.
type Frame struct {
	Type          string          `json:"type"`
	Version       uint64          `json:"version,omitzero"`
	Notifications []*Notification `json:"notifications,omitzero"`
	Notification  *Notification   `json:"notification,omitzero"`
	ID            string          `json:"id,omitzero"`
}

// Subscription delivers the changes after its snapshot.
type Subscription struct {
	Snapshot List
	// C delivers later frames; it is closed when the subscriber falls
	// too far behind, and its client subscribes again.
	C  <-chan Frame
	ch chan Frame
	c  *Center
}

// Subscribe returns all notifications and keeps delivering changes.
func (c *Center) Subscribe() *Subscription {
	c.mu.Lock()
	defer c.mu.Unlock()
	ch := make(chan Frame, subscriberBuffer)
	sub := &Subscription{Snapshot: c.listLocked(), C: ch, ch: ch, c: c}
	c.subs[sub] = struct{}{}
	return sub
}

// Close ends the subscription.
func (sub *Subscription) Close() {
	sub.c.mu.Lock()
	defer sub.c.mu.Unlock()
	if _, ok := sub.c.subs[sub]; ok {
		delete(sub.c.subs, sub)
		close(sub.ch)
	}
}

func (c *Center) publishLocked(f Frame) {
	f.Version = c.version
	for sub := range c.subs {
		select {
		case sub.ch <- f:
		default:
			delete(c.subs, sub)
			close(sub.ch)
		}
	}
}
