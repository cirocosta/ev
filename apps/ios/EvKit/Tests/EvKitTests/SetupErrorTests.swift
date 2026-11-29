@testable import EvKit
import Foundation
import Testing

/// A managed session's row as the server lists it, `status` and its
/// `provisioning` object as given.
private func listed(_ status: String, _ provisioning: String) throws -> SessionInfo {
    try JSONDecoder().decode(
        SessionInfo.self,
        from: Data(#"{"id":"s","status":"\#(status)","provisioning":\#(provisioning)}"#.utf8)
    )
}

/// One session through setup (#1444): pending, refused for capacity
/// with a typed code, refused with a generic error, then ready. A
/// recorded failure is not work under way: it does not count as at work
/// and the row says the last setup attempt failed. The wire status stays
/// `provisioning` throughout the failure; nothing reads English to tell
/// capacity from another failure.
@Test func aRecordedSetupFailureIsNotSetupUnderWay() throws {
    let pending = try listed("provisioning", #"{"ready":false}"#)
    #expect(pending.isAtWork, "a pending setup still counts")
    #expect(pending.setback == nil)
    #expect(pending.setupError == nil)

    let refused = try listed("provisioning", #"""
    {"ready":false,"error":{"phase":"composing","code":"pool_capacity",
     "message":"Volume composition failed: the pool has no free slots"}}
    """#)
    #expect(!refused.isAtWork)
    #expect(refused.status == "provisioning")
    #expect(refused.setupError?.code == "pool_capacity")
    #expect(refused.setback == .setupFailed("Volume composition failed: the pool has no free slots"))

    let generic = try listed("provisioning", #"{"ready":false,"error":{"message":"disk full"}}"#)
    #expect(!generic.isAtWork)
    #expect(generic.setupError?.code == nil)
    #expect(generic.setback == .setupFailed("disk full"))

    // an older server's general error, as a bare string.
    let older = try listed("provisioning", #"{"ready":false,"error":"no space"}"#)
    #expect(!older.isAtWork)
    #expect(older.setback == .setupFailed("no space"))

    let ready = try listed("idle", #"{"ready":true,"error":null}"#)
    #expect(ready.isProvisioned && ready.setupError == nil && ready.setback == nil && !ready.isAtWork)
}
