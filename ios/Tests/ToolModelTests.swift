import Foundation
import XCTest
@testable import PeerDesk

final class ToolModelTests: XCTestCase {
    func testTerminalMatchesWrapAndRespectUnicodeBoundaries() throws {
        let text = "桌面文件\n   📁 File 你好\nfile"
        let first = TerminalMatches(text: text, query: "FILE", index: 0)
        XCTAssertEqual(first.ranges.map { String(text[$0]) }, ["File", "file"])
        XCTAssertEqual(first.step(back: true), 1)
        let last = TerminalMatches(text: text, query: "file", index: 33)
        XCTAssertEqual(last.step(back: false), 0)
        let found = try XCTUnwrap(last.active)
        XCTAssertEqual(String(text[found]), "file")
        let annotated = AttributedString(text)
        XCTAssertNotNil(Range(found, in: annotated))
        XCTAssertNil(TerminalMatches(text: "", query: "x", index: 2).active)
        XCTAssertTrue(TerminalMatches(text: text, query: "", index: 0).ranges.isEmpty)
        XCTAssertEqual(TerminalMatches(text: "aaaa", query: "aa", index: 0).ranges.count, 2)
    }

    func testCreateFolderUsesOneNewComponentOnly() throws {
        let entries = [RemoteEntry(name: "existing", dir: true, size: 0)]
        for name in ["", ".", "..", "a/b", "a\\b", " ", "existing", "a\u{0}", "a\nb"] {
            XCTAssertFalse(ToolFiles.validFolderName(name, in: entries))
        }
        XCTAssertTrue(ToolFiles.validFolderName("发布 01", in: entries))
        let json = #"{"type":"created","name":"发布 01"}"#
        let event = try JSONDecoder().decode(ToolEvent.self, from: Data(json.utf8))
        guard case .created(let name) = event else { return XCTFail("Expected folder result") }
        XCTAssertEqual(name, "发布 01")
    }

    func testTerminalShortcutsNeverFlushPrivateDrafts() {
        let draft = "synthetic-input"
        for key in ["\t", "\u{1b}[A", "\u{1b}[B", "\u{1b}[C", "\u{1b}[D", "\u{7f}", "\u{04}"] {
            let stroke = TerminalInput(draft: draft, hidden: true, shortcut: key)
            XCTAssertEqual(stroke.payload, key)
            XCTAssertFalse(stroke.clearsDraft(sent: true))
        }
        for hidden in [true, false] {
            for key in ["\u{03}", "\u{1b}"] {
                let interrupt = TerminalInput(draft: draft, hidden: hidden, shortcut: key)
                XCTAssertEqual(interrupt.payload, key)
                XCTAssertTrue(interrupt.clearsDraft(sent: true))
                XCTAssertTrue(interrupt.clearsDraft(sent: false))
            }
            let enter = TerminalInput(draft: draft, hidden: hidden)
            XCTAssertEqual(enter.payload, draft + "\r")
            XCTAssertTrue(enter.clearsDraft(sent: true))
            XCTAssertFalse(enter.clearsDraft(sent: false))
        }
        XCTAssertEqual(TerminalInput(draft: "ls", hidden: false, shortcut: "\t").payload, "ls\t")
    }

    func testTerminalByteLimitIncludesSubmittedKeyAndPreservesUnicodeDraft() {
        let maximum = String(repeating: "a", count: 65_535)
        let submitted = TerminalInput(draft: maximum, hidden: false)
        XCTAssertNil(TerminalInput.problem(with: submitted.payload))
        let arrow = TerminalInput(draft: maximum, hidden: false, shortcut: "\u{1b}[A")
        XCTAssertEqual(TerminalInput.problem(with: arrow.payload), .tooLong)
        XCTAssertFalse(arrow.clearsDraft(sent: false))

        let large = String(repeating: "中", count: 21_846)
        let hidden = TerminalInput(draft: large, hidden: true)
        XCTAssertEqual(TerminalInput.problem(with: hidden.payload), .tooLong)
        XCTAssertFalse(hidden.clearsDraft(sent: false))
        let privateTab = TerminalInput(draft: large, hidden: true, shortcut: "\t")
        XCTAssertNil(TerminalInput.problem(with: privateTab.payload))
        XCTAssertEqual(TerminalInput.problem(with: "one\0two"), .nullCharacter)
    }

    func testCursorFollowsCellGridAndIgnoresBadCoordinates() {
        let cell = CGSize(width: 8.25, height: 17)
        func cursor(_ col: Int?, _ row: Int?, visible: Bool = true) -> CGRect? {
            TerminalFrame(text: "", cols: 80, rows: 24, cursorRow: row,
                          cursorCol: col, cursorVisible: visible).cursor(cell: cell)
        }
        XCTAssertNil(cursor(-1, 0))
        XCTAssertNil(cursor(0, nil))
        XCTAssertNil(cursor(0, 24))
        XCTAssertNil(cursor(80, 0))
        XCTAssertNil(cursor(0, 0, visible: false))
        XCTAssertEqual(cursor(0, 0), CGRect(x: 0, y: 0, width: 8.25, height: 17))
        XCTAssertEqual(cursor(79, 23), CGRect(x: 651.75, y: 391, width: 8.25, height: 17))
    }

    func testToolEventsAndRemotePaths() throws {
        let parser = JSONDecoder()
        func read(_ text: String) throws -> ToolEvent {
            try parser.decode(ToolEvent.self, from: Data(text.utf8))
        }
        guard case .listing(let path, let items, let truncated) = try read(
            #"{"type":"list","path":"C:\\Files","items":[{"name":"报告.txt","dir":false,"size":51,"modified":1}],"truncated":true}"#
        ) else { return XCTFail("expected list") }
        XCTAssertTrue(truncated)
        XCTAssertEqual(items.first?.size, 51)
        XCTAssertEqual(items.first?.modificationDate, Date(timeIntervalSince1970: 1))
        XCTAssertEqual(ToolFiles.child("folder", in: path), "C:\\Files\\folder")
        XCTAssertEqual(ToolFiles.child("folder", in: "/"), "/folder")
        XCTAssertEqual(ToolFiles.child("证据", in: "/home"), "/home/证据")
        for name in ["", "..", ".", "a/b", "a\\b", "a\0b"] {
            XCTAssertNil(ToolFiles.child(name, in: "/tmp"))
        }
        guard case .screen(let frame) = try read(
            #"{"type":"screen","text":"hello\r\nworld","cols":80,"rows":24,"cursorRow":1,"cursorCol":5,"cursorVisible":true}"#
        ) else { return XCTFail("expected screen") }
        XCTAssertEqual(frame.cursorCol, 5)
        XCTAssertEqual(frame.text, "hello\r\nworld")
        guard case .progress(let done, let total) = try read(
            #"{"type":"progress","done":5000000000,"total":9000000000}"#
        ) else { return XCTFail("expected progress") }
        XCTAssertEqual(done, 5_000_000_000)
        XCTAssertEqual(total, 9_000_000_000)
        XCTAssertThrowsError(try read(#"{"type":"downloaded","name":"noPath"}"#))
    }

    func testInvalidOrMissingModificationTimeDoesNotInventADate() throws {
        let entry = try JSONDecoder().decode(RemoteEntry.self,
            from: Data(#"{"name":"report","dir":false,"size":10}"#.utf8))
        XCTAssertNil(entry.modificationDate)
        for value in [UInt64(0), 253_402_300_800, UInt64.max] {
            XCTAssertNil(RemoteEntry(name: "file", dir: false, size: 10, modified: value).modificationDate)
        }
        let last = RemoteEntry(name: "folder", dir: true, size: 0, modified: 253_402_300_799)
        XCTAssertEqual(last.modificationDate, Date(timeIntervalSince1970: 253_402_300_799))
    }

    func testFileSortingKeepsFoldersFirstAndUnknownDatesLast() {
        let entries = [
            RemoteEntry(name: "report-10", dir: false, size: 4, modified: 300),
            RemoteEntry(name: "report-2", dir: false, size: 4, modified: 120),
            RemoteEntry(name: "video", dir: false, size: UInt64.max, modified: UInt64.max),
            RemoteEntry(name: "Projects", dir: true, size: 0, modified: 12),
            RemoteEntry(name: "Backups", dir: true, size: 0)
        ]
        let names = RemoteEntry.Order.name.sorted(entries).map(\.name)
        XCTAssertEqual(names, ["Backups", "Projects", "report-2", "report-10", "video"])
        let latest = RemoteEntry.Order.newest.sorted(entries)
        XCTAssertEqual(latest.map(\.name), ["Projects", "Backups", "report-10", "report-2", "video"])
        XCTAssertEqual(RemoteEntry.Order.largest.sorted(latest).map(\.name),
                       ["Backups", "Projects", "video", "report-2", "report-10"])
        XCTAssertEqual(RemoteEntry.matching("report", in: latest).map(\.name), ["report-10", "report-2"])
    }

    func testRemoteSearchKeepsOrderAndNeverChangesFileNames() {
        let entries = [
            RemoteEntry(name: "项目 Alpha", dir: true, size: 0),
            RemoteEntry(name: "résumé-Alpha.TXT", dir: false, size: 200),
            RemoteEntry(name: "报告.png", dir: false, size: 25)
        ]
        func names(_ query: String) -> [String] {
            RemoteEntry.matching(query, in: entries).map(\.name)
        }
        XCTAssertEqual(names(" \n"), entries.map(\.name))
        XCTAssertEqual(names(" ALpha "), ["项目 Alpha", "résumé-Alpha.TXT"])
        XCTAssertEqual(names("resume"), ["résumé-Alpha.TXT"])
        XCTAssertEqual(names("报告"), ["报告.png"])
        XCTAssertEqual(names(".dll"), [])
    }
}
