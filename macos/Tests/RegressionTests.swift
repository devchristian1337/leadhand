import CoreGraphics
import XCTest

@testable import leadhand

// One test per bug that reached a release, on the decision that was wrong.
//
// The tests load the executable without running it, so nothing in main.swift's
// top-level code has happened: its globals (`namedKeyCodes`, `toolDefs`, …) are
// not set up. Call only functions that do not read them. Globals in the other
// files are set up on first use and are safe.

final class RegressionTests: XCTestCase {
    // MARK: MCP messages

    /// A cancelled call ran to its end and was answered all the same.
    func testCancelledRequestsAreNotAnswered() {
        let first = RequestID(1)!, second = RequestID("1")!
        XCTAssertNotEqual(first, second)
        var requests = OpenRequests()
        requests.arrived(first)
        requests.arrived(second)
        XCTAssertTrue(requests.begin(first))
        XCTAssertFalse(requests.cancel(second), "the running request goes on")
        XCTAssertTrue(requests.finish(first))
        XCTAssertFalse(requests.begin(second), "cancelled while it waited")
        requests.arrived(first)
        XCTAssertTrue(requests.begin(first))
        XCTAssertTrue(requests.cancel(first))
        XCTAssertFalse(requests.finish(first))
        XCTAssertFalse(requests.cancel(first), "already done")
    }

    func testMessagesAreReadOrRefusedByTheJsonRpcRules() {
        func code(_ line: String) -> Int? {
            guard case .one(.invalid(_, let refusal)) = readInbound(Data(line.utf8)) else { return nil }
            return refusal.code
        }
        XCTAssertEqual(code("42"), -32600)
        XCTAssertEqual(code(#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#), -32600)
        XCTAssertEqual(code(#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#), -32600)
        XCTAssertEqual(code(#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#), -32600)
        XCTAssertEqual(code(#"{"id":1,"method":"ping"}"#), -32600)
        XCTAssertEqual(code(#"{"jsonrpc":"2.0","id":1,"method":"ping","params":[1]}"#), -32602)
        XCTAssertNil(code(#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
        guard case .malformed = readInbound(Data([0x22, 0xFF, 0x22])) else { return XCTFail("not UTF-8") }
        XCTAssertEqual(toolCallRefusal(["name": "nope"], known: ["wait"])?.code, -32602)
        XCTAssertEqual(toolCallRefusal([:], known: ["wait"])?.code, -32602)
        XCTAssertEqual(toolCallRefusal(["name": "wait", "arguments": "x"], known: ["wait"])?.code, -32602)
        XCTAssertNil(toolCallRefusal(["name": "wait", "arguments": NSNull()], known: ["wait"]))
        XCTAssertEqual(negotiatedProtocolVersion(["protocolVersion": "2099-01-01"]), "2025-11-25")
    }

    // MARK: right_click

    /// A right-click on app B's window went to app A, the one last read, at a
    /// point outside A's window.
    func testRightClickGoesToTheWindowUnderThePoint() {
        let a = WindowTarget(pid: 1, wid: 10, frame: CGRect(x: 0, y: 0, width: 100, height: 100))
        let b = WindowTarget(pid: 2, wid: 20, frame: CGRect(x: 200, y: 0, width: 100, height: 100))
        let point = CGPoint(x: 250, y: 50)

        XCTAssertEqual(pressTarget(at: point, under: b, app: nil, own: { a })?.wid, 20)
        // An app the caller named is not swapped for the one in front of it.
        let behind = WindowTarget(pid: 1, wid: 11, frame: CGRect(x: 150, y: 0, width: 300, height: 100))
        XCTAssertEqual(pressTarget(at: point, under: b, app: 1, own: { behind })?.wid, 11)
        XCTAssertEqual(pressTarget(at: point, under: b, app: 2, own: { nil })?.wid, 20)
        // No window at the point: refuse rather than post to one elsewhere.
        XCTAssertNil(pressTarget(at: point, under: b, app: 1, own: { a }))
        XCTAssertNil(pressTarget(at: point, under: nil, app: nil, own: { a }))
        XCTAssertNil(pressTarget(at: point, under: nil, app: nil, own: { nil }))
    }

    // MARK: browser_request_credentials

    /// "secret\r\n" was filled in as "secre", and a file holding only "\r\n"
    /// ended the server.
    func testSecretFileLosesOnlyItsTrailingLineEnding() {
        XCTAssertEqual(withoutTrailingLineEnding("secret\r\n"), "secret")
        XCTAssertEqual(withoutTrailingLineEnding("secret\n"), "secret")
        XCTAssertEqual(withoutTrailingLineEnding("secret"), "secret")
        XCTAssertEqual(withoutTrailingLineEnding("\r\n"), "")
        XCTAssertEqual(withoutTrailingLineEnding("\n"), "")
        XCTAssertEqual(withoutTrailingLineEnding(""), "")
        // One line ending, not all of them.
        XCTAssertEqual(withoutTrailingLineEnding("secret\n\n"), "secret\n")
        XCTAssertEqual(withoutTrailingLineEnding("two\r\nlines\r\n"), "two\r\nlines")
    }

    // MARK: select_text

    /// Selecting all of "👍 hello" left its last letter out.
    func testSelectTextOffsetsAreCharactersAndTheRangeIsUTF16() {
        func check(
            _ text: String, _ start: Int, _ length: Int?, _ location: Int, _ units: Int, line: UInt = #line
        ) {
            let range = utf16Range(in: text, start: start, length: length)
            XCTAssertEqual(range.location, location, "location", line: line)
            XCTAssertEqual(range.length, units, "length", line: line)
        }
        check("👍 hello", 0, nil, 0, 8)
        check("👍 hello", 2, 5, 3, 5)
        check("👍 hello", 0, 1, 0, 2)
        // A letter and its combining accent are two characters, as on Windows
        // and Linux.
        check("e\u{301}a", 2, 1, 2, 1)
        check("plain", 1, 3, 1, 3)
        // Past the end, or below zero.
        check("👍", 5, 2, 2, 0)
        check("plain", 3, Int.max, 3, 2)
        check("plain", -4, -1, 0, 5)
        check("", 0, nil, 0, 0)
    }

    // MARK: type_text

    /// Text went out sixteen characters to an event whatever their size, so
    /// emoji ran past what one event holds and were lost.
    func testTypedTextIsCutByUTF16UnitsBetweenCharacters() {
        // Nineteen units in one character.
        let family = "\u{1F468}\u{1F3FD}\u{200D}\u{1F469}\u{1F3FD}\u{200D}\u{1F467}\u{1F3FD}\u{200D}\u{1F466}\u{1F3FD}"
        let texts = [String(repeating: "👍", count: 40), "a" + String(repeating: "👍", count: 20), family, "x" + family + "y"]
        for text in texts {
            let chunks = typingChunks(text)
            XCTAssertTrue(chunks.allSatisfy { !$0.isEmpty && $0.count <= 16 }, "\(chunks.map(\.count))")
            XCTAssertEqual(chunks.flatMap { $0 }, Array(text.utf16))
            for chunk in chunks {
                XCTAssertFalse(String(decoding: chunk, as: UTF16.self).contains("\u{FFFD}"), "split a surrogate pair")
            }
        }
        // A character that does not fit any more starts the next piece whole.
        XCTAssertEqual(typingChunks(String(repeating: "a", count: 15) + "👍").map(\.count), [15, 2])
        XCTAssertEqual(typingChunks(String(repeating: "a", count: 33)).map(\.count), [16, 16, 1])
        XCTAssertEqual(typingChunks("").count, 0)

        // And that is what is sent: a key down and a key up for each piece.
        var events = 0
        synthesizeTypedText(texts[0]) { _ in events += 1 }
        XCTAssertEqual(events, typingChunks(texts[0]).count * 2)
    }

    // MARK: press_key

    /// press_key's events had no mark, so the hold on the person's keys took
    /// them for the person's and gave them to the person's window.
    func testPressedKeysCarryTheAgentsMark() throws {
        let unmarked = try XCTUnwrap(CGEventSource(stateID: .privateState))
        func marks(_ press: ((CGEvent?) -> Void) -> String?) -> [Int64] {
            var found: [Int64] = []
            let problem = press { event in
                found.append(event?.getIntegerValueField(.eventSourceUserData) ?? -1)
            }
            XCTAssertNil(problem)
            return found
        }
        // "\n" is resolved without main.swift's key tables.
        XCTAssertEqual(
            marks { synthesizeKeyPress("\n", modifiers: ["cmd"], deliver: $0) }, [agentEventMark, agentEventMark])
        // Remote control's keys are a person's and must stay without it.
        XCTAssertEqual(
            marks { synthesizeKeyPress("\n", modifiers: [], source: unmarked, deliver: $0) }, [0, 0])
    }

    // MARK: Minimized windows

    /// With one minimized window parked, input for the app's other minimized
    /// window was sent as if that one could take it.
    func testAnotherMinimizedWindowIsNotReachableThroughTheParkedOne() {
        // Windows 1 and 2 are minimized, 3 is open; 1 is parked.
        func reachable(_ asked: Int?) -> Bool {
            parkedWindowsReach(asked, parked: [1], same: { $0 == $1 }, minimized: { $0 != 3 })
        }
        XCTAssertFalse(reachable(2))
        XCTAssertTrue(reachable(1))
        XCTAssertTrue(reachable(3))
        XCTAssertTrue(reachable(nil))
    }

    // MARK: wait_for

    /// Waiting for something to go failed when its app quit, which is one way
    /// for it to go.
    func testWaitForGoneEndsWhenTheAppCloses() {
        func answer(_ out: String, first: Bool, running: Bool) -> String? {
            goneAnswer(out, app: "Calc", query: "Saving", elapsed: 40, firstRead: first, running: running)
        }
        let notRunning = "error: no running app matching 123"
        let closed = "gone after 40 ms\nCalc has no window open any more"
        XCTAssertEqual(answer(notRunning, first: false, running: false), closed)
        XCTAssertEqual(answer("Calc pid=123\n\n\(noWindowsNote) — …)", first: false, running: true), closed)
        // Never there to begin with, or refused for another reason: an error.
        XCTAssertEqual(answer(notRunning, first: true, running: false), notRunning)
        let blocked = "error: Calc is blocked"
        XCTAssertEqual(answer(blocked, first: false, running: true), blocked)
        // Still showing, then gone from a window that stays.
        XCTAssertNil(answer("filter: \"Saving\" — 1 matching element", first: false, running: true))
        XCTAssertEqual(
            answer("filter: \"Saving\" — 0 matching elements", first: false, running: true),
            "gone after 40 ms — nothing in Calc matches \"Saving\" any more")
    }
}
