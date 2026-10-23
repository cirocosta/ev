package cluster

import (
	"context"
	"errors"
	"os"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/microvm"
)

// supervisorEffects is the concrete asynchronous OS boundary. prepare has no
// lifecycle effects; start consumes only the supplied durable start state.
type supervisorEffects struct {
	prepare       func(context.Context, event.MachineState, string) (event.MachineStart, error)
	start         func(context.Context, event.MachineState) (*microvm.Runtime, error)
	verifyStopped func(context.Context, event.MachineState) error
}

type supervisorStatus struct {
	Recorded    event.MachineState
	Fenced      bool
	Pending     bool
	StopPending bool
	Err         error
}

type supervisorCommand struct {
	kind       string
	operation  string
	generation uint64
	stop       event.MachineStop
	reply      chan supervisorReply
}

type supervisorReply struct {
	status supervisorStatus
	err    error
}

type supervisorJournalResult struct {
	kind     string
	state    event.MachineState
	err      error
	poisoned bool
}

type supervisorEffectResult struct {
	token      uint64
	kind       string
	run        event.MachineRun
	start      event.MachineStart
	runtime    *microvm.Runtime
	started    event.MachineStarted
	err        error
	cleanupErr error
}

// machineSupervisor owns mutable lifecycle state. The journal goroutine owns
// physical appends; filesystem work and process joins never block this loop.
type machineSupervisor struct {
	commands   chan supervisorCommand
	done       chan struct{}
	state      event.MachineState
	effects    supervisorEffects
	runtime    *microvm.Runtime
	base       context.Context
	runCtx     context.Context
	cancel     context.CancelFunc
	fenced     bool
	broken     error
	diagnostic error
	closing    bool
	start      *supervisorCommand
	stop       *supervisorCommand
	prepared   *event.MachineStart
	started    *event.MachineStarted
	journal    chan event.MachineEvent
	writes     chan supervisorJournalResult
	results    chan supervisorEffectResult
	writing    string
	awaiting   event.MachineState
	working    string
	launched   bool
	verified   bool
	failed     bool
	exit       <-chan struct{}
	token      uint64
	extra      int
	writerDone chan error
}

// newMachineSupervisor takes ownership of j, including closing it. Unresolved
// replay must use the separate conservative recovery path before construction.
func newMachineSupervisor(
	lifetime context.Context, j *machineJournal, effects supervisorEffects,
) (*machineSupervisor, error) {
	state := j.State()
	if state.Phase != event.MachinePrepared && state.Phase != event.MachineIdle {
		return nil, errors.New("reconcile the unresolved machine before supervising it")
	}
	if effects.prepare == nil || effects.start == nil || effects.verifyStopped == nil {
		return nil, errors.New("machine supervisor requires prepared lifecycle effects")
	}
	s := &machineSupervisor{
		commands: make(chan supervisorCommand, 16), done: make(chan struct{}),
		state: state, effects: effects, base: context.WithoutCancel(lifetime), fenced: true,
		journal: make(chan event.MachineEvent, 1), writes: make(chan supervisorJournalResult, 1),
		results:    make(chan supervisorEffectResult, 1),
		writerDone: make(chan error, 1),
	}
	go s.writeJournal(j)
	go s.run(lifetime.Done())
	return s, nil
}

func (s *machineSupervisor) Status(ctx context.Context) (supervisorStatus, error) {
	return s.request(ctx, supervisorCommand{kind: "status"})
}

func (s *machineSupervisor) Start(
	ctx context.Context, operation string, previousGeneration uint64,
) (supervisorStatus, error) {
	return s.request(
		ctx,
		supervisorCommand{kind: "start", operation: operation, generation: previousGeneration},
	)
}

func (s *machineSupervisor) Stop(
	ctx context.Context,
	stop event.MachineStop,
) (supervisorStatus, error) {
	return s.request(ctx, supervisorCommand{kind: "stop", stop: stop})
}

// Close requests a forced, durably ordered stop and waits for owned work.
// Canceling ctx only stops waiting; it never cancels the accepted operation.
func (s *machineSupervisor) Close(ctx context.Context) error {
	_, err := s.request(ctx, supervisorCommand{kind: "close"})
	if err != nil {
		select {
		case <-s.done:
			return s.broken
		default:
			return err
		}
	}
	select {
	case <-s.done:
		return s.broken
	case <-ctx.Done():
		return ctx.Err()
	}
}

func (s *machineSupervisor) request(
	ctx context.Context,
	c supervisorCommand,
) (supervisorStatus, error) {
	c.reply = make(chan supervisorReply, 1)
	select {
	case <-s.done:
		return supervisorStatus{}, os.ErrClosed
	case <-ctx.Done():
		return supervisorStatus{}, ctx.Err()
	case s.commands <- c:
	}
	select {
	case reply := <-c.reply:
		return reply.status, reply.err
	case <-ctx.Done():
		return supervisorStatus{}, ctx.Err()
	case <-s.done:
		return supervisorStatus{}, os.ErrClosed
	}
}

func (s *machineSupervisor) snapshot() supervisorStatus {
	return supervisorStatus{
		Recorded: s.state,
		Fenced:   s.fenced,
		Pending: s.writing != "" || s.working != "" ||
			s.extra != 0,
		Err:         errors.Join(s.broken, s.diagnostic),
		StopPending: s.stop != nil,
	}
}

func (s *machineSupervisor) reply(c *supervisorCommand, err error) {
	if c != nil && c.reply != nil {
		c.reply <- supervisorReply{status: s.snapshot(), err: err}
	}
}

func (s *machineSupervisor) writeJournal(j *machineJournal) {
	defer func() { s.writerDone <- j.Close() }()
	for e := range s.journal {
		err := j.Append(e)
		s.writes <- supervisorJournalResult{kind: e.Type, state: j.State(), err: err, poisoned: j.broken != nil}
	}
}

func (s *machineSupervisor) run(lifetime <-chan struct{}) {
	defer close(s.done)
	defer func() {
		close(s.journal)
		if err := <-s.writerDone; err != nil && !errors.Is(err, s.broken) {
			s.broken = errors.Join(s.broken, err)
		}
	}()
	defer func() {
		if s.cancel != nil {
			s.cancel()
		}
	}()
	for {
		s.drive()
		if s.canClose() {
			return
		}
		select {
		case c := <-s.commands:
			s.handleCommand(c)
		case result := <-s.writes:
			s.handleWrite(result)
		case result := <-s.results:
			s.handleEffect(result)
		case <-s.exit:
			s.fenced, s.exit = true, nil
			s.beginTermination()
		case <-lifetime:
			lifetime = nil
			s.requestClose()
		}
	}
}

func (s *machineSupervisor) handleCommand(c supervisorCommand) {
	switch c.kind {
	case "status":
		s.reply(&c, nil)
	case "start":
		s.requestStart(c)
	case "stop":
		s.requestStop(c)
	case "close":
		s.requestClose()
		s.reply(&c, nil)
	}
}

func (s *machineSupervisor) requestStart(c supervisorCommand) {
	if !event.ValidID(c.operation) || c.generation == ^uint64(0) {
		s.reply(&c, errors.New("start requires a valid operation and available generation"))
		return
	}
	if s.broken != nil {
		s.reply(&c, s.broken)
		return
	}
	if c.operation == s.state.Start.Operation && c.generation+1 == s.state.Start.Run.Generation {
		s.reply(&c, nil)
		return
	}
	if s.closing || s.start != nil || s.writing != "" || s.working != "" {
		s.reply(&c, errors.New("machine lifecycle operation is busy or unavailable"))
		return
	}
	if c.generation != s.state.Start.Run.Generation ||
		(s.state.Phase != event.MachinePrepared && s.state.Phase != event.MachineIdle) {
		s.reply(&c, errors.New("start does not match the stopped machine generation"))
		return
	}
	s.start, s.fenced = &c, true
	token := s.beginEffect("prepare")
	s.launched, s.verified, s.failed = false, false, false
	state := s.state
	go func() {
		start, err := s.effects.prepare(s.base, state, c.operation)
		s.results <- supervisorEffectResult{kind: "prepare", token: token, start: start, err: err}
	}()
}

func (s *machineSupervisor) requestStop(c supervisorCommand) {
	if c.stop == s.state.Stop && s.state.Phase == event.MachineStopping {
		s.reply(&c, s.broken)
		return
	}
	if s.stop != nil {
		s.reply(&c, errors.New("machine stop is already pending"))
		return
	}
	run := s.pendingRun()
	if s.broken != nil || c.stop.Run != run || !event.ValidID(c.stop.Operation) ||
		c.stop.Operation == s.currentOperation() || run.Generation == 0 {
		s.reply(&c, errors.New("stop does not match the current machine operation"))
		return
	}
	if s.state.Phase == event.MachineIdle && s.start == nil {
		s.replyRecordedStop(c)
		return
	}
	s.stop, s.fenced = &c, true
}

func (s *machineSupervisor) replyRecordedStop(c supervisorCommand) {
	if c.stop.Operation != s.state.Stopped.Operation {
		s.reply(&c, errors.New("stop operation was not recorded for this generation"))
		return
	}
	s.reply(&c, nil)
}

func (s *machineSupervisor) pendingRun() event.MachineRun {
	if s.start != nil && !s.launched {
		generation := s.start.generation + 1
		return event.MachineRun{
			Generation: generation,
			ID:         event.MachineRuntimeID(s.state.Create.ID, generation),
		}
	}
	return s.state.Start.Run
}

func (s *machineSupervisor) requestClose() {
	s.closing, s.fenced = true, true
	if s.stop == nil && (s.start != nil || s.runtime != nil) {
		s.stop = &supervisorCommand{
			stop: event.MachineStop{Run: s.pendingRun(), Operation: event.NewID()},
		}
	}
}

func (s *machineSupervisor) canClose() bool {
	return s.closing && s.writing == "" && s.working == "" && s.runtime == nil && s.start == nil &&
		s.extra == 0
}

func (s *machineSupervisor) currentOperation() string {
	if s.state.Phase == event.MachineStopping {
		return s.state.Stop.Operation
	}
	if s.start != nil {
		return s.start.operation
	}
	return s.state.Start.Operation
}

func (s *machineSupervisor) append(e event.MachineEvent) {
	probe := e
	probe.Seq, probe.Time = s.state.Seq+1, time.Now()
	next, err := event.ApplyMachine(s.state, probe)
	if err != nil {
		s.fail(err)
		return
	}
	s.awaiting = next
	s.writing = e.Type
	s.journal <- e // one slot, and only one outstanding append
}

func (s *machineSupervisor) drive() {
	if s.broken != nil {
		s.driveBroken()
		return
	}
	if s.writing != "" {
		return
	}
	if s.prepared != nil {
		s.append(event.MachineEvent{Type: event.TypeMachineStart, Start: s.prepared})
		s.prepared = nil
		return
	}
	s.driveRuntime()
}

func (s *machineSupervisor) driveRuntime() {
	if s.stop != nil && s.state.Phase != event.MachineStopping &&
		s.state.Phase != event.MachineIdle &&
		s.state.Start.Run.Generation != 0 {
		s.append(event.MachineEvent{Type: event.TypeMachineStop, Stop: &s.stop.stop})
		return
	}
	if s.started != nil {
		s.append(event.MachineEvent{Type: event.TypeMachineStarted, Started: s.started})
		s.started = nil
		return
	}
	if s.working != "" {
		return
	}
	s.driveIdleWorker()
}

func (s *machineSupervisor) driveIdleWorker() {
	if s.failed {
		s.append(event.MachineEvent{Type: event.TypeMachineFailure, Failure: &event.MachineFailure{
			Run: s.state.Start.Run, Operation: s.currentOperation(),
			Message: "worker lifecycle failed; inspect the supervisor log before retrying",
		}})
		s.failed = false
		return
	}
	if s.verified {
		s.append(event.MachineEvent{Type: event.TypeMachineStopped, Stopped: &event.MachineStopped{
			Run: s.state.Start.Run, Operation: s.currentOperation(), Clean: false,
		}})
		return
	}
	if s.state.Phase == event.MachineStopping {
		s.beginTermination()
		return
	}
	if s.state.Phase == event.MachineStarting && !s.launched && s.start != nil {
		s.beginLaunch()
	}
}

func (s *machineSupervisor) handleWrite(result supervisorJournalResult) {
	if result.kind != s.writing {
		s.fail(errors.New("machine journal acknowledgement does not match its pending event"))
		return
	}
	s.writing = ""
	if result.err != nil {
		if s.canOmitDiagnostic(result) {
			// an optional diagnostic cannot consume the reserved stop capacity.
			s.diagnostic = result.err
			return
		}
		s.fail(result.err)
		return
	}
	// the writer supplies the actual durable timestamp, but every lifecycle
	// field and sequence must match the exact transition the owner submitted.
	s.awaiting.Time = result.state.Time
	if result.state != s.awaiting {
		s.fail(errors.New("machine journal result does not match its expected fold"))
		return
	}
	s.state = result.state
	s.afterWrite(result.kind)
}

func (s *machineSupervisor) canOmitDiagnostic(result supervisorJournalResult) bool {
	return result.kind == event.TypeMachineFailure && errors.Is(result.err, errMachineLogFull) &&
		!result.poisoned && s.verified && result.state == s.state
}

func (s *machineSupervisor) afterWrite(kind string) {
	switch kind {
	case event.TypeMachineStart:
		s.reply(s.start, nil)
		// retain the reservation until boot has finished, not its reply channel.
		if s.start != nil {
			s.start.reply = nil
		}
	case event.TypeMachineStop:
		s.reply(s.stop, nil)
		if s.stop != nil {
			s.stop.reply = nil
		}
		if s.working == "launch" && s.cancel != nil {
			s.cancel()
		}
	case event.TypeMachineStarted:
		s.start = nil
		// guest readiness and relay admission are a later explicit transition.
		s.fenced = true
	case event.TypeMachineStopped:
		s.verified, s.launched, s.start, s.stop = false, false, nil, nil
		s.fenced = true
	}
}

func (s *machineSupervisor) beginLaunch() {
	token := s.beginEffect("launch")
	s.launched = true
	s.runCtx, s.cancel = context.WithCancel(s.base)
	state := s.state
	go func() {
		runtime, started, err := s.launch(state)
		s.results <- supervisorEffectResult{
			kind: "launch", token: token, run: state.Start.Run,
			runtime: runtime, started: started, err: err,
		}
	}()
}

func (s *machineSupervisor) launch(
	state event.MachineState,
) (*microvm.Runtime, event.MachineStarted, error) {
	runtime, err := s.effects.start(s.runCtx, state)
	if err != nil {
		return runtime, event.MachineStarted{}, err
	}
	if runtime == nil {
		return nil, event.MachineStarted{}, errors.New("worker launch returned no owned runtime")
	}
	supervisor, err := microvm.ObserveProcess(os.Getpid())
	if err != nil {
		return runtime, event.MachineStarted{}, err
	}
	vmm, err := microvm.ObserveProcess(runtime.PID())
	return runtime, event.MachineStarted{
		Run: state.Start.Run, Operation: state.Start.Operation,
		Supervisor: machineProcess(supervisor), VMM: machineProcess(vmm),
	}, err
}

func machineProcess(p microvm.ProcessIdentity) event.MachineProcess {
	return event.MachineProcess{
		PID:        p.PID,
		BootID:     p.BootID,
		StartTicks: p.StartTicks,
		Executable: event.MachineFile{
			Device: p.Executable.Device,
			Inode:  p.Executable.Inode,
			Size:   p.Executable.Size,
		},
	}
}

func (s *machineSupervisor) handleEffect(result supervisorEffectResult) {
	if result.kind == "discard" {
		s.extra--
		return
	}
	if result.kind != s.working || result.token != s.token ||
		(result.kind != "prepare" && result.run != s.state.Start.Run) {
		s.fail(errors.New("machine effect completion does not match pending work"))
		s.discardRuntime(result.runtime)
		return
	}
	s.working = ""
	switch result.kind {
	case "prepare":
		s.finishPreparation(result)
	case "launch":
		s.finishLaunch(result)
	case "terminate":
		s.finishTermination(result)
	}
}

func (s *machineSupervisor) finishTermination(result supervisorEffectResult) {
	s.runtime, s.exit = nil, nil
	if s.cancel != nil {
		s.cancel()
		s.cancel, s.runCtx = nil, nil
	}
	if result.err != nil {
		s.fail(result.err)
		return
	}
	if result.cleanupErr != nil {
		s.failed = true
	}
	s.verified = true
}

func (s *machineSupervisor) finishPreparation(result supervisorEffectResult) {
	if result.err != nil {
		s.reply(s.start, result.err)
		s.reply(s.stop, result.err)
		s.start, s.stop = nil, nil
		return
	}
	if s.start == nil || result.start.Operation != s.start.operation {
		s.fail(errors.New("prepared start does not match its reserved operation"))
		return
	}
	probe := event.MachineEvent{
		Seq: s.state.Seq + 1, Time: time.Now(),
		Type: event.TypeMachineStart, Start: &result.start,
	}
	if _, err := event.ApplyMachine(s.state, probe); err != nil {
		s.reply(s.start, err)
		s.reply(s.stop, err)
		s.start, s.stop = nil, nil
		return
	}
	s.prepared = &result.start
}

func (s *machineSupervisor) fail(err error) {
	s.broken, s.fenced = err, true
	s.reply(s.start, err)
	s.reply(s.stop, err)
	s.start, s.stop = nil, nil
}

func (s *machineSupervisor) finishLaunch(result supervisorEffectResult) {
	s.runtime = result.runtime
	if result.err != nil {
		s.fenced, s.failed = true, true
		s.beginTermination()
		return
	}
	s.started, s.exit = &result.started, result.runtime.Done()
}

func (s *machineSupervisor) beginTermination() {
	if s.working != "" {
		return
	}
	token := s.beginEffect("terminate")
	s.fenced = true
	state, runtime := s.state, s.runtime
	go func() {
		var err error
		if runtime != nil {
			err = runtime.Close()
		}
		verify := s.effects.verifyStopped(s.base, state)
		s.results <- supervisorEffectResult{
			kind: "terminate", token: token, run: state.Start.Run,
			err: verify, cleanupErr: err,
		}
	}()
}

func (s *machineSupervisor) driveBroken() {
	s.fenced = true
	if !s.closing {
		return
	}
	if s.cancel != nil {
		s.cancel()
	}
	if s.runtime != nil && s.working == "" {
		s.beginTermination()
	}
}

func (s *machineSupervisor) beginEffect(kind string) uint64 {
	s.working = kind
	s.token++
	return s.token
}

func (s *machineSupervisor) discardRuntime(runtime *microvm.Runtime) {
	if runtime == nil || runtime == s.runtime {
		return
	}
	s.extra++
	go func() {
		_ = runtime.Close()
		s.results <- supervisorEffectResult{kind: "discard"}
	}()
}
