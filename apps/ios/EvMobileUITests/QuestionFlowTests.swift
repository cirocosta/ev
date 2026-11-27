import XCTest

/// A waiting question, from the question fixture; no server. Its stand-in
/// records what it is sent as a server's journal does, and the page shows
/// each stage by id.
@MainActor
final class QuestionFlowTests: XCTestCase {
    /// TEST_RUNNER_EV_DARK=1 runs in dark appearance, for its screenshots.
    override func setUp() async throws {
        let dark = ProcessInfo.processInfo.environment["EV_DARK"] == "1"
        XCUIDevice.shared.appearance = dark ? .dark : .light
        // the shared simulator may be left turned by another run.
        XCUIDevice.shared.orientation = .portrait
    }

    override func tearDown() async throws {
        XCUIDevice.shared.appearance = .light
    }

    private func launch(_ mode: String = "1") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_QUESTION_FIXTURE": mode, "EV_PHRASES": "off"]
        app.launch()
        XCTAssertTrue(app.staticTexts["question waits"].waitForExistence(timeout: 10), "no question waits")
        return app
    }

    private func stage(_ app: XCUIApplication, _ id: String) -> String {
        app.staticTexts["stage-\(id)"].firstMatch.label
    }

    /// #1569: a message sent while the question waits is recorded queued;
    /// then the Answer banner, tapped with the keyboard up or put away,
    /// opens the sheet, the answer is taken, and the queued message is
    /// delivered once as the turn goes on.
    func testAnswerAfterAQueuedMessageWithTheKeyboardUp() {
        answersAfterAQueuedMessage(keyboard: true)
    }

    func testAnswerAfterAQueuedMessageWithTheKeyboardAway() {
        answersAfterAQueuedMessage(keyboard: false)
    }

    private func answersAfterAQueuedMessage(keyboard: Bool) {
        let app = launch()
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText("and then say done")
        app.buttons["Send"].firstMatch.tap()
        let queued = app.staticTexts["and then say done: queued"]
        XCTAssertTrue(queued.waitForExistence(timeout: 5), "stage: the message was not recorded queued")
        if !keyboard {
            // the keyboard goes as a drag on the page puts it away.
            app.staticTexts["question waits"].swipeDown()
        }
        print("QUESTION-FLOW keyboard=\(keyboard) software keyboard shown: \(app.keyboards.firstMatch.exists)")
        keep("1569-\(keyboard ? "keyboard" : "no-keyboard")-1-queued", of: app)
        app.buttons.containing(.staticText, identifier: "Answer").firstMatch.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5), "stage: the sheet did not open")
        keep("1569-\(keyboard ? "keyboard" : "no-keyboard")-2-sheet", of: app)
        app.buttons["Blue"].firstMatch.tap()
        XCTAssertTrue(send.isEnabled, "stage: a choice does not enable Send Answer")
        send.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "stage: the answer was not taken")
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5), "stage: the question still waits")
        XCTAssertTrue(
            app.staticTexts["and then say done: delivered"].waitForExistence(timeout: 5),
            "stage: the queued message was not delivered"
        )
        XCTAssertEqual(app.staticTexts.matching(identifier: "stage-and then say done").count, 1, "delivered once")
        XCTAssertEqual(stage(app, "turn"), "idle")
        keep("1569-\(keyboard ? "keyboard" : "no-keyboard")-3-after", of: app)
    }

    /// #1547: what was chosen and written stays when the sheet is closed
    /// by its button or a swipe, and is there when it opens again.
    func testAnUnfinishedAnswerSurvivesClosing() {
        let app = launch()
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        banner.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        app.buttons["Blue"].firstMatch.tap()
        let words = app.textViews["own-words-0"].exists ? app.textViews["own-words-0"] : app.textFields["own-words-0"]
        words.tap()
        words.typeText("see /tmp/b2/log")
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "Close did not close")

        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected, "the choice was lost on Close")
        XCTAssertEqual(words.value as? String, "see /tmp/b2/log", "the words were lost on Close")
        keep("1547-1-reopened", of: app)

        // a swipe: the keyboard goes first, then the sheet, through half
        // height, is dragged away by its title.
        for _ in 0 ..< 4 where send.exists {
            let title = app.navigationBars["Question"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            title.press(
                forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.99)),
                withVelocity: .fast, thenHoldForDuration: 0
            )
        }
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "the swipe did not close")
        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected, "the choice was lost on a swipe")
        XCTAssertEqual(words.value as? String, "see /tmp/b2/log", "the words were lost on a swipe")
        send.tap()
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5), "the answer was not taken")
    }

    func testDecliningAQuestionRequiresConfirmation() {
        let app = launch()
        app.buttons.containing(.staticText, identifier: "Answer").firstMatch.tap()
        let decline = app.buttons["decline-answer"].firstMatch
        XCTAssertTrue(decline.waitForExistence(timeout: 5))
        let blue = app.buttons["Blue"].firstMatch
        blue.tap()

        decline.tap()
        let confirm = app.alerts["Decline this question?"]
        guard confirm.waitForExistence(timeout: 3) else {
            return XCTFail("Decline needs a confirmation before it answers the question")
        }
        confirm.buttons["Cancel"].tap()
        XCTAssertTrue(blue.isSelected)
        XCTAssertTrue(app.buttons["send-answer"].firstMatch.isEnabled)

        decline.tap()
        confirm.buttons["Decline"].tap()
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5))
    }

    func testAnUpdatedQuestionOpensWithAFreshDraft() {
        let app = launch("revised")
        app.buttons.containing(.staticText, identifier: "Answer").firstMatch.tap()
        let words = app.descendants(matching: .any)["own-words-0"].firstMatch
        XCTAssertTrue(words.waitForExistence(timeout: 5))
        words.tap()
        words.typeText("original note")
        app.buttons["Blue"].firstMatch.tap()

        let updated = app.buttons["Show Updated Question"]
        guard updated.waitForExistence(timeout: 5) else {
            return XCTFail("a different question under the same id needs a way to open the revision")
        }
        updated.tap()
        XCTAssertTrue(app.staticTexts["Green or gold?"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Blue"].exists)
        XCTAssertFalse(app.buttons["Green"].firstMatch.isSelected)
        XCTAssertFalse(app.buttons["Gold"].firstMatch.isSelected)
        XCTAssertNotEqual(words.value as? String, "original note")
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertFalse(send.isEnabled)
        app.buttons["Gold"].firstMatch.tap()
        send.tap()
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5))
    }

    /// A question settled elsewhere while its sheet is open says so in
    /// place, with nothing left to send, and Done closes it; the draft
    /// went with the question.
    func testAQuestionSettledElsewhereSaysSo() {
        let app = launch("elsewhere")
        app.buttons.containing(.staticText, identifier: "Answer").firstMatch.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        // the stand-in withdraws it as soon as a choice is made.
        app.buttons["Blue"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["No Longer Waiting"].waitForExistence(timeout: 5), "the sheet did not say so")
        XCTAssertFalse(send.exists, "an answer could still be sent")
        XCTAssertFalse(app.buttons["Close"].exists, "Done takes Close's place")
        keep("settled-1-elsewhere", of: app)
        app.buttons["Done"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["No Longer Waiting"].waitForNonExistence(timeout: 5), "Done did not close")
        XCTAssertTrue(app.staticTexts["no question"].exists)
        XCTAssertFalse(app.buttons.containing(.staticText, identifier: "Answer").firstMatch.exists)
    }

    /// #1681: the journal starts over while the sheet is open, and its
    /// replay, of the same life, asks the same question again. The sheet
    /// stays the person's form, and the choice and words are there when
    /// it opens again.
    func testAReplayOfTheSameQuestionKeepsTheAnswer() {
        let app = launch("replay")
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        banner.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        // the stand-in starts over and replays as soon as a choice is made.
        app.buttons["Blue"].firstMatch.tap()
        let words = app.textViews["own-words-0"].exists ? app.textViews["own-words-0"] : app.textFields["own-words-0"]
        words.tap()
        words.typeText("see /tmp/b2/log")
        XCTAssertFalse(app.staticTexts["No Longer Waiting"].exists, "the replay took the form away")
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected, "the replay lost the choice")
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "Close did not close")
        XCTAssertEqual(stage(app, "replays"), "replays: 1", "the journal did not start over")
        XCTAssertEqual(stage(app, "question"), "question waits")

        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected, "the choice was lost on the replay")
        XCTAssertEqual(words.value as? String, "see /tmp/b2/log", "the words were lost on the replay")
        keep("1681-replayed", of: app)
        send.tap()
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5), "the answer was not taken")
    }

    /// While a replay comes in, Send and Decline say so and wait, rather
    /// than refuse a tap; the banner stays through it, and once the replay
    /// is in, the kept answer sends.
    func testAReconnectSaysSoAndKeepsTheBanner() {
        let app = launch("reconnect")
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        banner.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        // the stand-in starts over as soon as a choice is made, and
        // replays four seconds later.
        app.buttons["Blue"].firstMatch.tap()
        let reconnecting = NSPredicate(format: "label == %@", "Reconnecting…")
        XCTAssertEqual(
            XCTWaiter.wait(for: [expectation(for: reconnecting, evaluatedWith: send)], timeout: 3),
            .completed
        )
        XCTAssertFalse(send.isEnabled, "Send could be tapped while reconnecting")
        XCTAssertFalse(app.buttons["decline-answer"].firstMatch.isEnabled, "Decline could be tapped while reconnecting")
        keep("reconnect-1-sheet", of: app)
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "Close did not close")
        XCTAssertTrue(banner.exists, "the banner left while the replay came in")
        keep("reconnect-2-banner", of: app)

        let replayed = app.staticTexts["replays: 1"]
        XCTAssertTrue(replayed.waitForExistence(timeout: 10), "the replay did not come in")
        XCTAssertTrue(banner.exists)
        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertEqual(send.label, "Send Answer")
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected, "the choice was lost on the replay")
        send.tap()
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5), "the answer was not taken")
    }

    /// #1718: the journal starts over and the stream names another life
    /// while its replay is held. The banner of the old life's question,
    /// kept through the reset, goes then, not when the replay is in.
    func testAnotherLifeRetiresTheBanner() {
        let app = launch("relineage")
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        XCTAssertTrue(banner.exists)
        XCTAssertTrue(app.staticTexts["replays: 0"].waitForExistence(timeout: 10), "the journal did not start over")
        XCTAssertTrue(banner.exists, "the banner left on the reset")
        XCTAssertTrue(app.staticTexts["life: another-life"].waitForExistence(timeout: 5), "no other life was named")
        XCTAssertTrue(banner.waitForNonExistence(timeout: 3), "the old life's banner stayed")
        keep("1718-another-life", of: app)
    }

    /// An answer on its way is frozen: the options and words cannot change
    /// while it is out, closed and opened again too, and Close still
    /// works; the taken answer then closes the sheet.
    func testAnAnswerOnItsWayCannotBeEdited() {
        let app = launch("hold")
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        banner.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        app.buttons["Blue"].firstMatch.tap()
        let words = app.textViews["own-words-0"].exists ? app.textViews["own-words-0"] : app.textFields["own-words-0"]
        words.tap()
        words.typeText("kept words")
        send.tap()
        XCTAssertEqual(send.label, "Sending", "the send is not shown")
        XCTAssertFalse(app.buttons["Red"].firstMatch.isEnabled, "an option could change while sending")
        XCTAssertFalse(words.isEnabled, "the words could change while sending")
        keep("frozen-1-sending", of: app)
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "Close did not close while sending")
        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertEqual(send.label, "Sending", "a reopened sheet lost the send")
        XCTAssertFalse(app.buttons["Red"].firstMatch.isEnabled, "an option could change after a reopen")
        XCTAssertFalse(words.isEnabled, "the words could change after a reopen")
        XCTAssertEqual(words.value as? String, "kept words")
        XCTAssertTrue(send.waitForNonExistence(timeout: 10), "the taken answer did not close the sheet")
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5))
    }

    func testACancelledAnswerKeepsTheSheetAndCanBeSentAgain() {
        let app = launch("cancel")
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        banner.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        app.buttons["Blue"].firstMatch.tap()
        let words = app.textViews["own-words-0"].exists ? app.textViews["own-words-0"] : app.textFields["own-words-0"]
        words.tap()
        words.typeText("Keep these words")
        send.tap()
        XCTAssertFalse(send.isEnabled, "the answer should be sending")
        let editable = NSPredicate { _, _ in send.exists && send.isEnabled }
        XCTAssertEqual(XCTWaiter.wait(for: [expectation(for: editable, evaluatedWith: nil)], timeout: 10), .completed)
        XCTAssertEqual(send.label, "Send Answer")
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected)
        XCTAssertEqual(words.value as? String, "Keep these words")
        keep("cancelled-answer-ready-to-retry", of: app)

        let close = app.buttons["Close"].firstMatch
        close.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5))
        XCTAssertEqual(stage(app, "answer-attempts"), "answer attempts: 1")
        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertTrue(send.isEnabled)
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isSelected)
        XCTAssertEqual(words.value as? String, "Keep these words")
        keep("cancelled-answer-reopened", of: app)

        close.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5))
        XCTAssertEqual(stage(app, "answer-attempts"), "answer attempts: 1", "reopening must not send")
        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        send.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 10), "only the accepted retry closes the sheet")
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5))
        XCTAssertEqual(stage(app, "answer-attempts"), "answer attempts: 2")
        keep("cancelled-answer-retry-accepted", of: app)
    }

    /// #1547: a refused answer keeps its edits and says why, closed and
    /// opened again, and is sent again from there.
    func testARefusedAnswerWaitsForARetry() {
        let app = launch("refuse")
        let banner = app.buttons.containing(.staticText, identifier: "Answer").firstMatch
        banner.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        app.buttons["Red"].firstMatch.tap()
        send.tap()
        XCTAssertFalse(app.buttons["Blue"].firstMatch.isEnabled, "an option could change while sending")
        let why = app.staticTexts["The server is busy."]
        XCTAssertTrue(why.waitForExistence(timeout: 10), "the refusal is not said")
        XCTAssertTrue(app.buttons["Blue"].firstMatch.isEnabled, "the refusal did not hand back the editor")
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5))
        banner.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertTrue(why.exists, "the refusal was lost on Close")
        XCTAssertTrue(app.buttons["Red"].firstMatch.isSelected, "the choice was lost on Close")
        keep("1547-2-refused", of: app)
        send.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 10), "the retry was not taken")
        XCTAssertTrue(app.staticTexts["no question"].waitForExistence(timeout: 5))
    }
}
