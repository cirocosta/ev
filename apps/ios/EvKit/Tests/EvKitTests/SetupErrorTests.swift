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

/// One session through setup: pending, a structured failure with a
/// code, a generic failure, then ready. A
/// recorded failure is not work under way: it does not count as at work
/// and the row says the last setup attempt failed. The wire status stays
/// `provisioning` throughout the failure; nothing reads English to tell
/// one failure from another.
@Test func aRecordedSetupFailureIsNotSetupUnderWay() throws {
    let pending = try listed("provisioning", #"{"ready":false}"#)
    #expect(pending.isAtWork, "a pending setup still counts")
    #expect(pending.setback == nil)
    #expect(pending.setupError == nil)

    let refused = try listed("provisioning", #"""
    {"ready":false,"error":{"phase":"composing","code":"source_unavailable",
     "message":"Volume composition failed: source unavailable"}}
    """#)
    #expect(!refused.isAtWork)
    #expect(refused.status == "provisioning")
    #expect(refused.setupError?.code == "source_unavailable")
    #expect(refused.setback == .setupFailed("Volume composition failed: source unavailable"))

    let generic = try listed("provisioning", #"{"ready":false,"error":{"message":"disk full"}}"#)
    #expect(!generic.isAtWork)
    #expect(generic.setupError?.code == nil)
    #expect(generic.setback == .setupFailed("disk full"))

    let ready = try listed("idle", #"{"ready":true,"error":null}"#)
    #expect(ready.isProvisioned && ready.setupError == nil && ready.setback == nil && !ready.isAtWork)
}

/// API 12 provisioning errors are objects, not bare strings. Reject the
/// malformed response rather than mistaking an unrecognized failure for active setup.
@Test func provisioningRejectsRetiredErrorShape() throws {
    #expect(throws: DecodingError.self) {
        try listed("provisioning", #"{"ready":false,"error":"no space"}"#)
    }
    let nullError = try listed("provisioning", #"{"ready":false,"error":null}"#)
    #expect(nullError.isAtWork && nullError.setupError == nil)
    let absent = try JSONDecoder().decode(SessionInfo.self, from: Data(#"{"id":"s","status":"idle"}"#.utf8))
    #expect(!absent.isAtWork && !absent.isProvisioned && absent.setupError == nil)

    let validList = #"""
    [{"id":"a","status":"idle"},
     {"id":"b","status":"provisioning","provisioning":{"ready":false,
      "error":{"phase":"composing","message":"disk full"}}}]
    """#
    let rows = try JSONDecoder().decode([SessionInfo].self, from: Data(validList.utf8))
    #expect(rows.map(\.id) == ["a", "b"])
    #expect(rows[1].setback == .setupFailed("disk full"))
    let invalidList = #"""
    [{"id":"a","status":"idle"},
     {"id":"b","status":"provisioning","provisioning":{"ready":false,"error":"disk full"}}]
    """#
    #expect(throws: DecodingError.self) {
        try JSONDecoder().decode([SessionInfo].self, from: Data(invalidList.utf8))
    }
}
