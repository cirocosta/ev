# Stop the displayed turn

The button represents one turn. Its label can still be on screen after the
server finishes that turn. Capture a nonempty ID when rendering the command
and retain it across dispatch, a control claim and retry. The server checks
that ID under the session lock before signaling the worker.

[Composer](../../apps/ios/EvMobile/SessionDetail/Composer.swift) and
[SessionMenu](../../apps/ios/EvMobile/SessionDetail/SessionMenu.swift) use
the rendered [State](../../apps/ios/EvMobile/SessionDetail/SessionState.swift).
[Command](../../apps/ios/EvKit/Sources/EvKit/Command.swift) omits the
precondition for a nil or empty ID. That wire operation can cancel whatever
is running when [Session::interrupt](../../crates/ev-session/src/lib.rs)
receives it.

The model separates journal changes, stream observation, rendering, the
tap, task dispatch and server admission. It covers two distinct turns of
one journal and one Stop request. The server can finish A, start B, and
admit the request at any time. A refused control claim is equivalent to no
cancellation. Ownership changes are a separate effect: on a server with
`interrupt-take-control-v1`, [commandClaiming](../../apps/ios/EvKit/Sources/EvKit/Client.swift)
takes control only with the guarded stop, so a stale stop moves no control
([#1567](https://github.com/cirocosta/ev/issues/1567)); an older server still
gets a claim, then the stop. The model assumes distinct turn IDs and makes no
delivery or progress promise.

[StopTargetTests](../../apps/ios/EvMobileTests/StopTargetTests.swift)
`stopKeepsTheTurnOnItsButton` checks that the rendered command keeps its turn.
[InterruptControlTests](../../apps/ios/EvKit/Tests/EvKitTests/InterruptControlTests.swift)
`aGuardedServerTakesControlOnlyWithTheStop` and
`aStaleGuardedStopChangesNoController` cover the control transfer.

| Configuration | What the checker observes |
| --- | --- |
| Guarded | The server can signal only the turn on the button that was tapped. |
| `reread` | Tap A, observe idle, dispatch without a turn, then admit on B. Reading the new turn B directly is also unsafe. |
| `unchecked` | Send the captured A, advance to B, then ignore the precondition at admission. |
| `witness` | Tap A and admit the request while A is still running. This deliberately violates `NeverStops`. |
