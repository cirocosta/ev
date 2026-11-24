import SwiftUI
import WidgetKit

/// The widget: ev's first page, on the Home Screen. A place to say what
/// to do, and shortcuts under it: dictate, talk in a live voice room,
/// compose, see the sessions. Nothing in it is live: it shows no
/// session and asks no server, so it is never stale and costs nothing.
/// Each part is a link into the app (see `Launch` there).
@main
struct EvWidgets: WidgetBundle {
    var body: some Widget {
        StartWidget()
    }
}

struct StartWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "dev.cirocosta.ev.start", provider: Still()) { _ in
            Start()
        }
        .configurationDisplayName("ev")
        .description("Start a session, by typing or by voice.")
        .supportedFamilies([.systemSmall, .systemMedium])
    }
}

/// One entry that never changes.
private struct Still: TimelineProvider {
    struct Entry: TimelineEntry {
        let date = Date.now
    }

    func placeholder(in _: Context) -> Entry {
        Entry()
    }

    func getSnapshot(in _: Context, completion: @escaping (Entry) -> Void) {
        completion(Entry())
    }

    func getTimeline(in _: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        completion(Timeline(entries: [Entry()], policy: .never))
    }
}

/// Reads the size the widget was given; the view itself takes it as a
/// value, so it can be drawn anywhere.
private struct Start: View {
    @Environment(\.widgetFamily) private var family

    var body: some View {
        StartView(small: family == .systemSmall)
            .containerBackground(for: .widget) { Paper.background }
    }
}
