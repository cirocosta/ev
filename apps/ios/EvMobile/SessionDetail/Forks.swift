import EvKit
import Foundation

/// The forks a session's page has asked for. One request at a time for
/// each place in the session, under one id: a second tap while the first
/// is on its way does nothing, and a second try after a lost answer makes
/// no second fork. The fork opens only over the page that asked, while
/// that page is still the one shown.
struct Forks {
    private struct Place: Hashable {
        let seq: UInt64
        let life: String
    }

    private var ids: [Place: String] = [:]
    private var flying: Set<Place> = []
    /// The page that asked is the one on screen.
    var shown = true

    /// The id to fork under at `seq`, or nil while a request for that
    /// place is already on its way.
    mutating func begin(at seq: UInt64, life: String = "", make: () -> String = { EvID.make() }) -> String? {
        let place = Place(seq: seq, life: life)
        guard flying.insert(place).inserted else { return nil }
        let id = ids[place] ?? make()
        ids[place] = id
        return id
    }

    /// The request for `seq` came back; whether its fork may open.
    mutating func end(at seq: UInt64, life: String = "", made: Bool) -> Bool {
        flying.remove(Place(seq: seq, life: life))
        return made && shown
    }
}
