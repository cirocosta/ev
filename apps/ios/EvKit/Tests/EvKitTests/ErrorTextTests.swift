@testable import EvKit
import Foundation
import Testing

// What a person reads when a request fails (#1679): a plain sentence that
// says what to do, with the raw text kept as a detail.

struct ErrorTextTests {
    @Test(arguments: [
        (URLError.Code.cannotConnectToHost, "Can't reach the server."),
        (.cannotFindHost, "Can't reach the server."),
        (.dnsLookupFailed, "Can't reach the server."),
        (.timedOut, "The server took too long to answer."),
        (.notConnectedToInternet, "This device is offline."),
        (.dataNotAllowed, "This device is offline."),
        (.networkConnectionLost, "The connection dropped."),
        (.secureConnectionFailed, "Couldn't make a secure connection."),
        (.serverCertificateUntrusted, "Couldn't make a secure connection."),
        (.serverCertificateHasBadDate, "Couldn't make a secure connection."),
    ])
    func aTransportErrorSaysWhatHappenedAndWhatToDo(code: URLError.Code, opening: String) throws {
        let text = try #require(ErrorText(URLError(code)))
        #expect(text.summary.hasPrefix(opening))
        #expect(!text.summary.contains("NSURLErrorDomain"), "no raw code in the sentence")
        let detail = try #require(text.detail)
        #expect(detail.contains("NSURLErrorDomain \(code.rawValue)"), "the raw code stays as a detail")
    }

    @Test func aBridgedNSErrorMapsLikeAURLError() throws {
        let raw = NSError(domain: NSURLErrorDomain, code: NSURLErrorCannotConnectToHost)
        let text = try #require(ErrorText(raw))
        #expect(text.summary.hasPrefix("Can't reach the server."))
        #expect(text.detail?.contains("-1004") == true)
    }

    @Test func aCancellationSaysNothing() {
        #expect(ErrorText(URLError(.cancelled)) == nil)
        #expect(ErrorText(CancellationError()) == nil)
        #expect(ErrorText(NSError(domain: NSURLErrorDomain, code: NSURLErrorCancelled)) == nil)
    }

    @Test func serverTextIsCapitalisedAsASentence() throws {
        let refused = EvError(status: 403, code: "forbidden", message: "the credential may not access checks")
        let text = try #require(ErrorText(refused))
        #expect(text.summary == "The credential may not access checks.")
        #expect(text.detail == "HTTP 403 forbidden")

        let punctuated = try #require(ErrorText(EvError(status: 409, code: "conflict", message: "Busy. Try again!")))
        #expect(punctuated.summary == "Busy. Try again!", "a sentence already ended is left alone")

        let bare = try #require(ErrorText(EvError(status: 502, code: "", message: "")))
        #expect(bare.summary == "The server answered with an error.")
        #expect(bare.detail == "HTTP 502")
    }

    @Test func aTransportFailureWrappedAsARefusalStillMaps() throws {
        // Jira keeps failures as refusals with no status, to branch on codes.
        let wrapped = EvError(transport: URLError(.timedOut))
        #expect(wrapped.status == 0)
        let text = try #require(ErrorText(wrapped))
        #expect(text.summary.hasPrefix("The server took too long to answer."))
        #expect(text.detail?.contains("-1001") == true)
    }

    @Test func anyOtherErrorReadsAsASentenceWithItsDomain() throws {
        let other = NSError(domain: "Example", code: 7, userInfo: [NSLocalizedDescriptionKey: "something broke"])
        let text = try #require(ErrorText(other))
        #expect(text.summary == "Something broke.")
        #expect(text.detail == "Example 7")
    }

    @Test func anErrorTypeOfTheAppsOwnHasNoCodeToShow() throws {
        struct Unplugged: LocalizedError {
            var errorDescription: String? {
                "its machine is not connected"
            }
        }
        let text = try #require(ErrorText(Unplugged()))
        #expect(text.summary == "Its machine is not connected.")
        #expect(text.detail == nil, "a Swift type's name and code say nothing to a person")
    }

    @Test func aWrittenMessageIsItsOwnSummary() {
        let text: ErrorText = "Not archived: the session changed. Try again."
        #expect(text.summary == "Not archived: the session changed. Try again.")
        #expect(text.detail == nil)
    }
}
