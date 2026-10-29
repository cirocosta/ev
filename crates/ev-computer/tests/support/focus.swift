var failures=0
func test(_ name: String, _ body: () throws -> Void) {
    do { try body(); print("test \(name) ... ok") }
    catch { failures += 1; print("test \(name) ... FAILED: \(error)") }
}
func expect(_ condition: Bool, _ message: String) throws {
    guard condition else { throw Failure(message) }
}
func rejects(_ body: () throws -> Void) throws -> String {
    do { try body() }
    catch let error as Failure { return error.message }
    throw Failure("verification unexpectedly succeeded")
}

test("foreground disagreement rejects otherwise successful AX verification") {
    var queriedAX=false
    let error=try rejects {
        try verifyFocus(123,foreground:{456}) { queriedAX=true }
    }
    try expect(error.contains("foreground"),"missing foreground diagnostic: \(error)")
    try expect(!queriedAX,"AX must not override foreground disagreement")
}
test("missing foreground fails closed") {
    _ = try rejects { try verifyFocus(123,foreground:{nil}) {} }
}
test("agreement accepts AX verification") {
    var queriedAX=false
    try verifyFocus(123,foreground:{123}) { queriedAX=true }
    try expect(queriedAX,"AX verification was skipped")
}
test("focus theft during AX verification fails closed") {
    var foreground:Int32=123
    _ = try rejects { try verifyFocus(123,foreground:{foreground}) { foreground=456 } }
}
test("AX verification error is preserved") {
    let error=try rejects {
        try verifyFocus(123,foreground:{123}) { throw Failure("ambiguous AX window match") }
    }
    try expect(error=="ambiguous AX window match","AX failure was discarded")
}
test("actual NSWorkspace foreground is required even if AX says yes") {
    let actual=NSWorkspace.shared.frontmostApplication?.processIdentifier
    let other:Int32 = actual==123 ? 456 : 123
    _ = try rejects { try verifyFocus(other) {} }
}

test("bounded focus wait keeps the last verification error") {
    var calls=0; var pauses=0
    let error=try rejects {
        try waitForFocus(attempts:3,pause:{pauses += 1}) {
            calls += 1
            throw Failure(calls==3 ? "target window has sheets" : "foreground mismatch")
        }
    }
    try expect(calls==3 && pauses==2,"focus wait was not bounded")
    try expect(error=="target window has sheets","last useful error was lost: \(error)")
}
test("focus wait services workspace notification delivery") {
    var delivered=false
    DispatchQueue.main.async { delivered=true }
    try waitForFocus(attempts:3) {
        if !delivered { throw Failure("workspace notification pending") }
    }
    try expect(delivered,"focus wait starved the main run loop")
}
test("focus wait stops on first agreement") {
    var calls=0
    try waitForFocus(attempts:3,pause:{}) {
        calls += 1
        if calls==1 { throw Failure("activation pending") }
    }
    try expect(calls==2,"focus wait continued after verification")
}
test("stale launch identity refuses focus before any activation") {
    let stale=Window(id:0,pid:ProcessInfo.processInfo.processIdentifier,app:"fixture",title:"",bounds:Rect(.zero),birth:"stale",layer:0,alpha:1,cursor:false)
    let error=try rejects { try focus(stale) }
    try expect(error.contains("process identity changed"),"stale identity was not rejected: \(error)")
}
test("missing process refuses focus before any activation") {
    let missing=Window(id:0,pid:Int32.max,app:"fixture",title:"",bounds:Rect(.zero),birth:"missing",layer:0,alpha:1,cursor:false)
    let error=try rejects { try focus(missing) }
    try expect(error.contains("process identity changed"),"missing process was not rejected: \(error)")
}

if failures>0 { exit(1) }
