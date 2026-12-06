import XCTest

/// Two fingers zoom the PC's picture on the phone and back (a user's report, 2026-12-06: a pinch did nothing), in touch
/// mode and in mouse mode, with the mouse's controls over the picture or not: the picture's accessibility value is the
/// zoom ("100%" fitted). The rail is put away for each pinch: a pinch in starts with the fingers far apart, one of them
/// on the rail otherwise, which is no finger on the picture. Needs a server and a stand-in PC that is online (scripts/run_ios_ui_tests.sh): their login
/// comes as QQ_TEST_LOGIN ("server|pin|user|password") and the PC's name as QQ_TEST_PC (xcodebuild passes TEST_RUNNER_
/// variables on without the prefix).
final class PinchTest: XCTestCase {
    private var app: XCUIApplication!

    override func setUpWithError() throws {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        guard let login = env["QQ_TEST_LOGIN"], let pc = env["QQ_TEST_PC"] else {
            throw XCTSkip("no test server (scripts/run_ios_ui_tests.sh)")
        }
        app = XCUIApplication()
        app.launchEnvironment["QUEQIAO_TEST_LOGIN"] = login
        app.launchEnvironment["QUEQIAO_TEST_CONNECT"] = pc
        app.launchArguments = ["-queqiaoSkipGuide"]
        app.launch()
    }

    func testPinchZoomsInEveryMode() throws {
        let picture = app.descendants(matching: .any)["picture"]
        XCTAssertTrue(picture.waitForExistence(timeout: 60), "no session picture")
        // The first pictures, and the kept choices sent.
        sleep(6)
        XCTAssertEqual(zoom(picture), 100)

        pinchInAndOut(picture, "touch mode")

        choose(["mode_mouse"])
        XCTAssertTrue(app.descendants(matching: .any)["mouse_left"].waitForExistence(timeout: 5),
                      "no mouse buttons in mouse mode")
        pinchInAndOut(picture, "mouse mode with its buttons")

        choose(["mode_touch", "virtual_mouse_switch"])
        XCTAssertTrue(app.descendants(matching: .any)["virtual_mouse_pad"].waitForExistence(timeout: 5),
                      "no virtual mouse")
        pinchInAndOut(picture, "touch mode with the virtual mouse")
    }

    /// The zoom in percent, as the picture says it (0: it says none).
    private func zoom(_ picture: XCUIElement) -> Int {
        Int((picture.value as? String ?? "").replacingOccurrences(of: "%", with: "")) ?? 0
    }

    private func pinchInAndOut(_ picture: XCUIElement, _ how: String) {
        app.descendants(matching: .any)["rail_hide"].tap()
        sleep(1)
        picture.pinch(withScale: 2.5, velocity: 2)
        let wait = Date().addingTimeInterval(3)
        while zoom(picture) <= 100 && Date() < wait { usleep(100_000) }
        XCTAssertGreaterThan(zoom(picture), 120, "a pinch out did not zoom in (\(how))")
        picture.pinch(withScale: 0.2, velocity: -2)
        let back = Date().addingTimeInterval(3)
        while zoom(picture) > 100 && Date() < back { usleep(100_000) }
        XCTAssertEqual(zoom(picture), 100, "a pinch in did not zoom back out (\(how))")
        app.descendants(matching: .any)["rail_show"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["rail_controls"].waitForExistence(timeout: 5), "no rail again")
    }

    /// The control center opened, `ids` tapped in turn (a switch at its own switch, on the row's right), closed.
    private func choose(_ ids: [String]) {
        app.descendants(matching: .any)["rail_controls"].tap()
        for id in ids {
            let element = app.descendants(matching: .any)[id]
            XCTAssertTrue(element.waitForExistence(timeout: 5), "no \(id)")
            // Further down the page: brought into sight first.
            for _ in 0..<4 where !element.isHittable { app.scrollViews.firstMatch.swipeUp() }
            if element.elementType == .switch {
                element.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.5)).tap()
            } else {
                element.tap()
            }
        }
        app.descendants(matching: .any)["rail_controls"].tap()
        sleep(1)
    }
}
