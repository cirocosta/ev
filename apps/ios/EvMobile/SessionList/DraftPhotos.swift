import EvKit
import SwiftUI

/// The photos of a New Session draft (#1568, #1777): picked, taken or
/// shared, prepared off the main actor, with the slots of those still
/// on their way held so the draft never passes the server's limit.
/// Shared pictures come from the inbox only as far as there is room,
/// and leave it only once kept by a start or removed by the person.
@MainActor @Observable
final class DraftPhotos {
    private(set) var items: [StartPhoto] = []
    /// Photos being read or prepared, whose slots are held.
    private(set) var preparing = 0
    /// Shared pictures that wait in the inbox for room.
    private(set) var sharesWaiting = 0
    /// Slots held while shared files are read.
    private var shareRoom = 0
    private(set) var adopting = false
    @ObservationIgnored private let shares: ShareIntake

    init(shares: ShareIntake = ShareIntake()) {
        self.shares = shares
    }

    /// How many more photos the draft takes, counting those on their way.
    var room: Int {
        max(0, StartPhoto.limit - items.count - preparing - shareRoom)
    }

    var isEmpty: Bool {
        items.isEmpty && !isPreparing
    }

    /// Includes shared photos whose slots are held while they are claimed.
    var isPreparing: Bool {
        preparing > 0 || shareRoom > 0
    }

    /// Prepares picked or taken photos, holding their places first so
    /// quick picks never pass the limit between them.
    func add(_ loads: [() async -> Data?], report: @escaping (String) -> Void) {
        let taken = min(loads.count, room)
        if taken < loads.count {
            report("A message can have up to \(StartPhoto.limit) images.")
        }
        preparing += taken
        Task {
            for load in loads.prefix(taken) {
                defer { preparing -= 1 }
                guard let data = await load() else {
                    report("This image could not be read.")
                    continue
                }
                do {
                    let photo = try await Composer.prepare(data)
                    withAnimation(.snappy) { items.append(StartPhoto(photo: photo)) }
                } catch {
                    report(ErrorText(error)?.summary ?? error.localizedDescription)
                }
            }
        }
    }

    /// Takes as many shared pictures as there is room for, unsent. The
    /// rest wait in the inbox, as does one that cannot be read.
    func adoptShares(report: @escaping (String) -> Void) {
        guard !adopting else { return }
        adopting = true
        Task {
            // only slots for pictures that wait: none held when none do.
            let waiting = await shares.available().count
            shareRoom = min(room, waiting)
            let claimed = await shares.claim(room: shareRoom)
            shareRoom = 0
            preparing += claimed.count
            // one at a time: only a prepared photo is held, never a queue
            // of originals.
            for file in claimed {
                defer { preparing -= 1 }
                guard let photo = await ShareIntake.prepare(file) else {
                    shares.fail(file)
                    report("A shared picture could not be read. It stays saved for ev.")
                    continue
                }
                withAnimation(.snappy) { items.append(StartPhoto(photo: photo, source: file)) }
            }
            sharesWaiting = await shares.available().count
            adopting = false
        }
    }

    /// The person takes a photo out; a shared one leaves the inbox too.
    func remove(_ photo: StartPhoto) {
        items.removeAll { $0.id == photo.id }
        if let source = photo.source {
            shares.acknowledge([source])
        }
    }

    /// A start kept these photos on disk: shared files can go.
    func kept(_ photos: [StartPhoto]) async {
        await shares.acknowledge(photos.compactMap(\.source)).value
    }

    /// Shared files a restored start holds the bytes of.
    func hold(_ photos: [StartPhoto]) {
        shares.hold(photos.compactMap(\.source))
    }

    /// A start took these photos: any added since stay.
    func taken(_ ids: [StartPhoto.ID]) {
        items.removeAll { ids.contains($0.id) }
    }
}
