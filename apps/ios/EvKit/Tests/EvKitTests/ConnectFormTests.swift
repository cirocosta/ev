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
