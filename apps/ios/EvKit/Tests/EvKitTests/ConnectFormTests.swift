@testable import EvKit
import Foundation
import Testing

/// A pairing code whose address names no port is that address, as the
/// code gives it: one origin, with its token, not a search of the
/// tailnet's ports. Once the address is edited, what is typed is read as
/// before: a bare name is searched for again, with no token.
@Test func aPairingWithoutAPortIsItsExactAddress() throws {
    let link = try #require(URL(string: "ev://connect?url=http://studio.local/&token=secret"))
    let pairing = try #require(Pairing(link: link))
    var form = ConnectForm()
    form.take(pairing)
    #expect(form.target == .exact(pairing.url, token: "secret"))

    form.address = "studio.local"
    #expect(form.target == .search(Address.candidates("studio.local")))
    // typing the code's address back is the same machine again.
    form.address = pairing.url.absoluteString
    #expect(form.target == .exact(pairing.url, token: "secret"))
}

/// A machine that was found and asks for no token gets none, whatever
/// the fields held for another one: its requests carry no Authorization.
@Test func anOpenOfferGetsNoCredential() throws {
    let a = try #require(URL(string: "http://100.64.0.7:7450"))
    let b = try #require(URL(string: "http://100.64.0.9:7448"))
    var form = ConnectForm()
    form.take(Pairing(url: a, token: "secret"))
    form.choose(b, open: true)
    #expect(form.target == .exact(b, token: ""))
    let client = EvClient(
        endpoint: Endpoint(baseURL: b, token: form.token),
        clientName: "test",
        configuration: .ephemeral
    )
    #expect(client.request("/v1/info").value(forHTTPHeaderField: "Authorization") == nil)

    // even when what was typed was for this very address.
    form.address = b.absoluteString
    form.token = "typed"
    form.choose(b, open: true)
    #expect(form.target == .exact(b, token: ""))
}

/// A found machine that asks for a token starts with an empty one: the
/// token of the machine chosen before goes nowhere else. The token typed
/// for it then goes to it, and a second tap on it keeps that token.
@Test func aLockedOfferStartsWithoutAnotherMachinesToken() throws {
    let a = try #require(URL(string: "http://100.64.0.7:7450"))
    let c = try #require(URL(string: "http://192.168.1.4:7448"))
    var form = ConnectForm()
    form.take(Pairing(url: a, token: "secret"))
    form.choose(c, open: false)
    #expect(form.target == .exact(c, token: ""))

    form.token = "token-c"
    form.choose(c, open: false)
    #expect(form.target == .exact(c, token: "token-c"))

    // the pairing's machine again: its token was cleared, not kept aside.
    form.choose(a, open: false)
    #expect(form.target == .exact(a, token: ""))
}

/// What is typed keeps its reading: a bare name is a search, an address
/// with a port is that address with the token, and nothing is no target.
@Test func aTypedAddressIsReadAsBefore() throws {
    var form = ConnectForm()
    #expect(form.target == nil)
    form.address = "xps"
    form.token = "secret"
    #expect(form.target == .search(Address.candidates("xps")))
    form.address = "xps:7450"
    #expect(try form.target == .exact(#require(URL(string: "http://xps:7450")), token: "secret"))
}
