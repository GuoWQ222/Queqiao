import XCTest

/// The session's gestures and choices as a finger makes them. Two fingers zoom the PC's picture on the phone and back (a user's report, 2026-12-06: a pinch did nothing), in touch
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

    /// The session ended from the app (the PC hears it leave), so the next test's session is taken at once.
    override func tearDownWithError() throws {
        guard let app else { return }
        let controls = app.descendants(matching: .any)["rail_controls"]
        guard controls.exists else { return }
        controls.tap()
        let disconnect = app.descendants(matching: .any)["tile_disconnect"]
        if disconnect.waitForExistence(timeout: 3) {
            disconnect.tap()
            sleep(2)
        }
    }

    func testPinchZoomsInEveryMode() throws {
        let picture = waitForPicture()
        // The kept choices sent.
        sleep(3)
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

    /// The Network page's relay server section, and a session no relay can carry: "Always through a relay server" on
    /// with a server that has none (this test's) takes effect from the next session (said at once), which ends with
    /// the direct way offered once; that brings the picture back. The switch then goes off again.
    func testRelayAlwaysOffersTheDirectWayOnce() throws {
        waitForPicture()
        sleep(2)
        openNetworkPage()
        XCTAssertTrue(app.descendants(matching: .any)["relay_auto"].exists, "no Automatic relay choice")
        XCTAssertTrue(app.descendants(matching: .any)["relay_none"].exists, "no word that the server names no relays")
        tapSwitch("relay_always")
        XCTAssertTrue(app.descendants(matching: .any)["pc_notice"].waitForExistence(timeout: 5),
                      "no word of when the relay choice applies")
        // The next session: disconnected, and connected again from the device list.
        app.descendants(matching: .any)["rail_controls"].tap()
        sleep(1)
        app.descendants(matching: .any)["rail_controls"].tap()
        app.descendants(matching: .any)["tile_disconnect"].tap()
        let pc = ProcessInfo.processInfo.environment["QQ_TEST_PC"] ?? ""
        let connect = app.descendants(matching: .any)["connect:\(pc)"]
        XCTAssertTrue(connect.waitForExistence(timeout: 20), "no device list after disconnecting")
        connect.tap()
        let direct = app.descendants(matching: .any)["direct_once"]
        XCTAssertTrue(direct.waitForExistence(timeout: 40), "no offer of the direct way after no relay could carry it")
        let stage = app.descendants(matching: .any)["stage"]
        XCTAssertTrue(stage.label.contains("relay"), "the failure does not say why: \(stage.label)")
        // The stand-in PC still waits (30 s) for the refused session's offer; its next session comes after: tapped
        // 10 s on, the app's own 30 s wait for the PC's answer outlasts the PC's.
        sleep(10)
        direct.tap()
        waitForPicture()
        sleep(2)
        openNetworkPage()
        tapSwitch("relay_always")
    }

    /// The session's picture, with frames on it: the stage's words (connecting, waiting for the picture) gone. The PC
    /// may still be ending the session of the test before.
    @discardableResult
    private func waitForPicture() -> XCUIElement {
        let picture = app.descendants(matching: .any)["picture"]
        XCTAssertTrue(picture.waitForExistence(timeout: 60), "no session screen")
        let stage = app.descendants(matching: .any)["stage"]
        let wait = Date().addingTimeInterval(90)
        while stage.exists && Date() < wait { usleep(250_000) }
        XCTAssertFalse(stage.exists, "no picture from the PC: \(stage.exists ? stage.label : "")")
        return picture
    }

    private func openNetworkPage() {
        let controls = app.descendants(matching: .any)["rail_controls"]
        XCTAssertTrue(controls.waitForExistence(timeout: 10), "no rail")
        controls.tap()
        let tile = app.descendants(matching: .any)["tile_network"]
        XCTAssertTrue(tile.waitForExistence(timeout: 5), "no Network tile")
        tile.tap()
    }

    /// The switch `id` tapped at its own switch, on the row's right, brought into sight first.
    private func tapSwitch(_ id: String) {
        let element = app.descendants(matching: .any)[id]
        XCTAssertTrue(element.waitForExistence(timeout: 5), "no \(id)")
        for _ in 0..<4 where !element.isHittable { app.scrollViews.firstMatch.swipeUp() }
        element.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.5)).tap()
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
