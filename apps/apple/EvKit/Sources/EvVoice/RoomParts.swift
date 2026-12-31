import EvKit
import Foundation

/// What a live room needs of its server: the room's admission, status and
/// controls, and the socket its sound travels on. The session's own
/// server gives it; a test gives a stand-in, to deliver answers late and
/// out of turn.
public protocol RoomLink: Sendable {
    func open(session: String, attempt: String) async throws -> (RoomKey, LiveRoom.Snapshot)
    /// The room's status; `kept`, the one last read, is answered again
    /// when nothing changed, by a server that can say so briefly.
    func status(_ key: RoomKey, kept: LiveRoom.Snapshot?) async throws -> LiveRoom.Snapshot
    func control(_ key: RoomKey, _ action: String) async throws -> LiveRoom.Snapshot
    /// Ends the room; true once the server confirms it let the room go.
    func end(_ key: RoomKey) async -> Bool
    /// Releases the room admitted under `attempt`, if any, for a room whose
    /// admission answer was lost: true once the server confirms none is
    /// held for it.
    func release(session: String, attempt: String) async -> Bool
    func socket(_ key: RoomKey) -> any RoomSocket
}

/// The socket a room's sound travels on, either way.
public protocol RoomSocket: Sendable {
    /// Sends one packet; `done` says whether it failed.
    func send(_ packet: Data, done: @escaping @Sendable (Bool) -> Void)
    /// The next message; nil for one that is not sound.
    func receive() async throws -> Data?
    func close()
    /// How the far end closed it, for the record.
    var closing: String { get }
}

/// What a live room needs of the device's microphone and speaker.
public protocol RoomSound: AnyObject, Sendable {
    var captured: (@Sendable (UInt64, Data) -> Void)? { get set }
    var failed: (@Sendable (String) -> Void)? { get set }
    /// The system took the sound away: an interruption, or a reset of its
    /// media services. Capture is already shut when this is said.
    var interrupted: (@Sendable () -> Void)? { get set }
    /// The system lets the room have its microphone and speaker.
    var isAvailable: Bool { get }
    var captureEpoch: UInt64? { get set }
    var isSpeaking: Bool { get }
    /// What each half of the sound did so far, for the record.
    var summary: String { get }
    func start() throws
    func stop()
    func play(_ audio: Data)
    func flush()
}

/// Optional diagnostics supplied by the app. Leave these off the audio path.
public struct RoomTrace: Sendable {
    let note: @Sendable (String) -> Void
    let dump: @Sendable (String) -> Void

    public init(note: @escaping @Sendable (String) -> Void, dump: @escaping @Sendable (String) -> Void) {
        self.note = note
        self.dump = dump
    }
}
