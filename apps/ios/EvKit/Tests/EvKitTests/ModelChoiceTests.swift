@testable import EvKit
import Foundation
import Testing

/// Two providers that offer a model of the same name, at different efforts.
private func overlapping() throws -> Catalog {
    try JSONDecoder().decode(Catalog.self, from: Data(#"""
    {"models":["shared","solo"],"efforts":["low","medium"],"providers":[
      {"name":"router","models":["shared","solo"],"efforts":["low","medium"]},
      {"name":"claude","models":["shared","opus"],"efforts":["high","max"],
       "model_efforts":{"opus":["medium","high"]}}]}
    """#.utf8))
}

private let usual = ModelSelection(choice: ModelChoice(provider: "router", model: "shared"), effort: "medium")

/// A pick names its provider: the same model name under another provider
/// is another choice, with that provider's efforts (#1387).
@Test func aModelIsChosenWithItsProvider() throws {
    let catalog = try overlapping()
    let router = ModelChoice(provider: "router", model: "shared")
    let claude = ModelChoice(provider: "claude", model: "shared")
    #expect(router != claude)
    #expect(catalog.offers(router) && catalog.offers(claude))
    #expect(!catalog.offers(ModelChoice(provider: "router", model: "opus")))
    #expect(!catalog.offers(ModelChoice(provider: "gone", model: "shared")))
    #expect(catalog.efforts(for: router) == ["low", "medium"])
    #expect(catalog.efforts(for: claude) == ["high", "max"])
    #expect(catalog.efforts(for: ModelChoice(provider: "claude", model: "opus")) == ["medium", "high"])

    // each provider picked in turn, the model's text unchanged: the pick
    // stays with its provider, and the effort becomes one it can run at.
    var picked = catalog.settled(ModelSelection(choice: claude, effort: "medium", deliberate: true), usual: usual)
    #expect(picked == ModelSelection(choice: claude, effort: "high", deliberate: true))
    picked = catalog.settled(ModelSelection(choice: router, effort: picked.effort, deliberate: true), usual: usual)
    #expect(picked == ModelSelection(choice: router, effort: "medium", deliberate: true))
    // an effort both take is kept.
    let opus = ModelChoice(provider: "claude", model: "opus")
    #expect(catalog.settled(ModelSelection(choice: opus, effort: "medium", deliberate: true), usual: usual).effort ==
        "medium")
}

/// On another machine's catalog a pick is checked whole. One it offers
/// stays; one it does not is given up for the usual, visibly, and is
/// never moved to another provider's model of the same name.
@Test func aPickIsCheckedAgainstTheMachinesCatalog() throws {
    let catalog = try overlapping()
    let elsewhere = ModelSelection(
        choice: ModelChoice(provider: "codex", model: "shared"),
        effort: "high",
        deliberate: true
    )
    let settled = catalog.settled(elsewhere, usual: usual)
    #expect(settled.choice == usual.choice && !settled.deliberate)
    #expect(settled.effort == "medium", "an effort the usual model runs at")
    // nothing picked: the machine's usual, at its usual effort.
    let blank = ModelSelection(choice: ModelChoice(provider: "", model: ""), effort: "")
    #expect(catalog.settled(blank, usual: usual) == usual)
    // a default carried from another machine follows this one's usual.
    let carried = ModelSelection(choice: ModelChoice(provider: "claude", model: "opus"), effort: "medium")
    #expect(catalog.settled(carried, usual: usual).choice == usual.choice)
}

/// A server that lists no providers has one: its models are the usual
/// provider's, and nothing new is asked of it.
@Test func aCatalogWithoutProvidersKeepsItsOneChoice() throws {
    let old = try JSONDecoder().decode(Catalog.self, from: Data(#"{"models":["a","b"],"efforts":["low"]}"#.utf8))
    let a = ModelChoice(provider: "router", model: "a")
    #expect(old.offers(a) && old.offers(ModelChoice(provider: "", model: "b")))
    #expect(!old.offers(ModelChoice(provider: "router", model: "c")))
    #expect(old.efforts(for: a) == ["low"])
    let picked = old.settled(
        ModelSelection(choice: ModelChoice(provider: "router", model: "b"), effort: "medium", deliberate: true),
        usual: ModelSelection(choice: a, effort: "low")
    )
    #expect(picked == ModelSelection(
        choice: ModelChoice(provider: "router", model: "b"),
        effort: "low",
        deliberate: true
    ))
}

/// The session entry a server returns for a start on `provider`.
private func started(_ provider: String, _ model: String, _ effort: String) throws -> SessionInfo {
    try JSONDecoder().decode(SessionInfo.self, from: Data("""
    {"id":"s","cwd":"/w","status":"idle","updated":"2026-10-18T18:00:00Z",
     "provider":"\(provider)","model":"\(model)","effort":"\(effort)"}
    """.utf8))
}

/// A machine starts the next session on the model its last one used,
/// while it still offers it; another machine keeps its own.
@Test func aMachineRemembersTheModelItLastStartedWith() throws {
    let suite = "model-memory-\(UUID().uuidString)"
    let defaults = try #require(UserDefaults(suiteName: suite))
    defer { defaults.removePersistentDomain(forName: suite) }
    let memory = ModelMemory(defaults)
    let mac = try #require(URL(string: "http://127.0.0.1:7449"))
    let xps = try #require(URL(string: "http://127.0.0.1:7458"))
    #expect(memory.recall(on: mac) == nil)

    try memory.remember(started("claude", "opus", "high"), on: mac)
    try memory.remember(started("router", "solo", "low"), on: xps)
    // a server that names no provider or model teaches nothing.
    try memory.remember(started("", "solo", "low"), on: mac)
    let catalog = try overlapping()
    let opus = ModelSelection(choice: ModelChoice(provider: "claude", model: "opus"), effort: "high")
    #expect(catalog.usual(usual, remembered: ModelMemory(defaults).recall(on: mac)) == opus)
    let solo = ModelSelection(choice: ModelChoice(provider: "router", model: "solo"), effort: "low")
    #expect(catalog.usual(usual, remembered: memory.recall(on: xps)) == solo)
    // the remembered model is the usual one: nothing was picked by hand.
    let blank = ModelSelection(choice: ModelChoice(provider: "", model: ""), effort: "")
    #expect(catalog.settled(blank, usual: catalog.usual(usual, remembered: opus)) == opus)
    // another machine's usual, carried here, takes this one's effort too.
    let carried = ModelSelection(choice: ModelChoice(provider: "router", model: "shared"), effort: "low")
    #expect(catalog.settled(carried, usual: catalog.usual(usual, remembered: opus)) == opus)

    // two providers offer `shared`: the one the session ran on is kept,
    // whatever the server's default provider is now.
    try memory.remember(started("claude", "shared", "max"), on: mac)
    let shared = ModelSelection(choice: ModelChoice(provider: "claude", model: "shared"), effort: "max")
    #expect(catalog.usual(usual, remembered: memory.recall(on: mac)) == shared)

    // a model the server stopped offering gives way to its default.
    let gone = ModelSelection(choice: ModelChoice(provider: "claude", model: "retired"), effort: "high")
    #expect(catalog.usual(usual, remembered: gone) == usual)
    // an effort the model no longer runs at becomes one it does.
    let tired = ModelSelection(choice: ModelChoice(provider: "claude", model: "opus"), effort: "max")
    #expect(catalog.usual(usual, remembered: tired).effort == "medium")
}
