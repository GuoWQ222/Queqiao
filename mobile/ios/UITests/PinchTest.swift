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
        if name.contains("testCancelBeforeFirstPicture") && env["QQ_SLOW_FIRST_PICTURE"] != "1" {
            throw XCTSkip("needs a delayed test picture")
        }
        app = XCUIApplication()
        if name.contains("testFirstConnectionInLandscape") {
            app.launchArguments = ["-gestureGuideSeen", "NO"]
        } else {
            app.launchEnvironment["QUEQIAO_TEST_LOGIN"] = login
            app.launchEnvironment["QUEQIAO_TEST_CONNECT"] = pc
            app.launchArguments = ["-queqiaoSkipGuide"]
        }
        // In English (the phone is in Chinese for its Pinyin keyboard: scripts/run_ios_ui_tests.sh), but for the
        // Pinyin test: the keyboard follows the app's language.
        if name.contains("testLandscapeRail") {
            app.launchArguments += ["-mode", name.contains("Mouse") ? "mouse" : "touch",
                                    "-tabletTouch", "YES", "-railHidden", "NO", "-mouseButtons", "YES"]
        }
        if !name.contains("Pinyin") {
            app.launchArguments += ["-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        }
        app.launch()
    }

    /// The session ended from the app (the PC hears it leave), so the next test's session is taken at once.
    override func tearDownWithError() throws {
        guard let app else { return }
        let all = app.descendants(matching: .any)
        if all["rail_show"].exists { all["rail_show"].tap() }
        let controls = all["rail_controls"]
        guard controls.exists else { return }
        let disconnect = all["tile_disconnect"]
        // A failed assertion can leave a subpage open. Close it before opening
        // the main controls, so the next case doesn't inherit a busy test PC.
        if !disconnect.exists {
            if all["tools_back"].exists { controls.tap() }
            controls.tap()
        }
        if disconnect.waitForExistence(timeout: 3) {
            sleep(1)
            disconnect.tap()
            sleep(2)
        }
    }

    // Use test_agent with QQ_TEST_FIRST_FRAME_DELAY_MS=5000 and at least two sessions.
    func testCancelBeforeFirstPictureAndReconnect() throws {
        let pc = try XCTUnwrap(ProcessInfo.processInfo.environment["QQ_TEST_PC"])
        let all = app.descendants(matching: .any)
        let cancel = all["cancel_connect"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 8))
        XCTAssertTrue(all["stage"].exists)
        XCTAssertFalse(all["rail_controls"].exists)
        cancel.tap()
        let connect = all["connect:\(pc)"]
        XCTAssertTrue(connect.waitForExistence(timeout: 3))
        connect.tap()
        XCTAssertTrue(cancel.waitForExistence(timeout: 3))
        waitForPicture()
        XCTAssertFalse(cancel.exists)
        XCTAssertTrue(all["rail_controls"].exists)
    }

    func testSmallWindowButton() throws {
        _ = waitForPicture()
        app.buttons["rail_controls"].tap()
        let tile = app.descendants(matching: .any)["tile_small_window"]
        XCTAssertTrue(tile.waitForExistence(timeout: 5))
        tile.tap()
        // Reading the app's UI while it leaves can activate it again. Observe
        // the system screen first, then restore the session explicitly.
        sleep(2)
        let image = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        image.name = "pip"
        image.lifetime = .keepAlways
        add(image)
        // XCTest can report the app as foreground while its floating video is
        // onscreen. Verify the Home Screen itself, not the process state.
        let homeIcon = XCUIApplication(bundleIdentifier: "com.apple.springboard").icons["Queqiao"].firstMatch
        let home = homeIcon.exists && homeIcon.isHittable
        if !home && app.staticTexts["This phone has no small window (picture in picture)."].exists {
            XCTAssertTrue(app.buttons["rail_controls"].isHittable)
            throw XCTSkip("AVKit does not support PiP on this test device.")
        }
        #if QUEQIAO_SIDELOAD
        XCTAssertTrue(home, "Expected a tappable Home Screen behind the video.")
        homeIcon.tap()
        #else
        XCTAssertFalse(home)
        XCTAssertTrue(app.buttons["pip_restore"].waitForExistence(timeout: 4))
        #endif
        let restore = app.buttons["pip_restore"]
        if restore.waitForExistence(timeout: 3) { restore.tap() }
        let rail = app.buttons["rail_controls"]
        XCTAssertTrue(rail.waitForExistence(timeout: 6))
        let restored = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isHittable == true"), object: rail)
        XCTAssertEqual(XCTWaiter.wait(for: [restored], timeout: 5), .completed)
        _ = waitForPicture()
    }

    /// Center a row without flinging it past the viewport before XCTest can tap it.
    private func reveal(_ row: XCUIElement) {
        let scroll = app.scrollViews.firstMatch
        for _ in 0..<5 {
            let frame = scroll.frame
            let dy = row.frame.midY - frame.midY
            if abs(dy) < frame.height * 0.38 { break }
            let distance = max(-0.55, min(0.55, dy / frame.height))
            let first = scroll.coordinate(withNormalizedOffset: CGVector(dx: 0.66, dy: 0.5 + distance / 2))
            let last = scroll.coordinate(withNormalizedOffset: CGVector(dx: 0.66, dy: 0.5 - distance / 2))
            first.press(forDuration: 0.08, thenDragTo: last, withVelocity: .slow, thenHoldForDuration: 0.2)
        }
    }

    func testLandscapeRailInTabletTouchMode() { checkLandscapeRail(mouse: false) }

    func testLandscapeRailInMouseMode() { checkLandscapeRail(mouse: true) }

    func testFirstConnectionInLandscape() throws {
        let env = ProcessInfo.processInfo.environment
        let login = try XCTUnwrap(env["QQ_TEST_LOGIN"]).components(separatedBy: "|")
        let pc = try XCTUnwrap(env["QQ_TEST_PC"])
        XCTAssertEqual(login.count, 4)
        let device = XCUIDevice.shared
        let original = device.orientation
        defer { device.orientation = original }
        device.orientation = .portrait
        let user = app.textFields["user"]
        if !user.waitForExistence(timeout: 3) {
            app.buttons["menu"].tap()
            app.buttons["Log out"].tap()
        }
        XCTAssertTrue(user.waitForExistence(timeout: 5))
        if app.textFields["server"].exists {
            app.textFields["server"].tap()
            app.textFields["server"].typeText(login[0])
            app.textFields["pin"].tap()
            app.textFields["pin"].typeText(login[1])
        }
        user.tap()
        user.typeText(login[2])
        let password = app.secureTextFields["password"]
        password.tap()
        password.typeText(login[3] + "\n")
        let connect = app.buttons["connect:\(pc)"]
        XCTAssertTrue(connect.waitForExistence(timeout: 15))
        device.orientation = .landscapeLeft
        connect.tap()
        let next = app.buttons["guide_next"]
        XCTAssertTrue(next.waitForExistence(timeout: 45))
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        next.tap()
        app.buttons["guide_done"].tap()
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        app.buttons["rail_controls"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["tile_disconnect"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        app.buttons["rail_controls"].tap()
    }

    func testControlsOnlyShowKeyboardWhenInputIsOpened() {
        let picture = waitForPicture()
        let controls = app.buttons["rail_controls"]
        let keyboard = app.keyboards.firstMatch
        let panel = app.descendants(matching: .any)["keyboard_panel"]
        let disconnect = app.descendants(matching: .any)["tile_disconnect"]

        picture.tap()
        XCTAssertFalse(keyboard.exists)
        controls.tap()
        XCTAssertTrue(disconnect.waitForExistence(timeout: 5))
        XCTAssertFalse(panel.exists)
        XCTAssertFalse(keyboard.exists)
        controls.tap()
        picture.tap()
        XCTAssertFalse(keyboard.exists)

        app.buttons["rail_keyboard"].tap()
        XCTAssertTrue(panel.waitForExistence(timeout: 5))
        app.buttons["keyboard_tab_input"].tap()
        XCTAssertTrue(keyboard.waitForExistence(timeout: 5))
        app.buttons["keyboard_close"].tap()
        let hidden = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: keyboard)
        XCTAssertEqual(XCTWaiter.wait(for: [hidden], timeout: 5), .completed)
        controls.tap()
        XCTAssertTrue(disconnect.waitForExistence(timeout: 5))
        XCTAssertFalse(keyboard.exists)
        controls.tap()
    }

    private func checkLandscapeRail(mouse: Bool) {
        let device = XCUIDevice.shared
        let before = device.orientation
        defer { device.orientation = before }
        device.orientation = .landscapeLeft
        waitForPicture()
        let controls = app.buttons["rail_controls"]
        let keyboard = app.buttons["rail_keyboard"]
        if mouse { XCTAssertTrue(app.descendants(matching: .any)["mouse_left"].waitForExistence(timeout: 5)) }

        func openScreens() {
            controls.tap()
            let tile = app.buttons["tile_screens"]
            XCTAssertTrue(tile.waitForExistence(timeout: 5))
            for _ in 0..<4 where !tile.isHittable { app.scrollViews.firstMatch.swipeUp() }
            tile.tap()
        }
        func selected(_ number: Int) {
            let row = app.buttons["screen_\(number)"]
            let expectation = XCTNSPredicateExpectation(predicate: NSPredicate(format: "selected == true"), object: row)
            XCTAssertEqual(XCTWaiter.wait(for: [expectation], timeout: 5), .completed)
        }
        func swipe(from button: XCUIElement, by dy: CGFloat) {
            let start = button.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            // Let SwiftUI observe the full drag before lifting on a busy simulator.
            start.press(forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: 0, dy: dy)),
                        withVelocity: .slow, thenHoldForDuration: 0.2)
        }

        openScreens()
        selected(1)
        swipe(from: controls, by: 100)
        selected(3)
        swipe(from: keyboard, by: -75)
        selected(1)
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        controls.tap()
        if mouse {
            choose(["tile_view_only"])
            XCTAssertFalse(keyboard.isEnabled)
        }
        openScreens()
        swipe(from: keyboard, by: -75)
        selected(2)
        device.orientation = .portrait
        let gap = (controls.frame.maxX + keyboard.frame.minX) / 2
        let start = app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: gap, dy: controls.frame.midY))
        start.press(forDuration: 0.05, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -75)))
        if !app.buttons["screen_2"].exists { openScreens() }
        selected(2)
        controls.tap()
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
        // The panel still slides in: a tap now lands on what is under the tile when it stops.
        sleep(1)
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

    /// The phone's Chinese Pinyin keyboard (the Simulator in Chinese in scripts/run_ios_ui_tests.sh, and the app with it
    /// for this test: the keyboard follows the app's language): its letters compose on the phone, shown over the picture, and the candidate chosen is typed on the PC (the script finds 你好
    /// in the stand-in PC's report). A user's report, 2026-12-06: a letter on the Pinyin keyboard did nothing.
    func testPinyinTypesChinese() throws {
        waitForPicture()
        sleep(2)
        app.descendants(matching: .any)["rail_keyboard"].tap()
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 10), "no phone keyboard")
        sleep(1)
        for letter in ["n", "i", "h", "a", "o"] { tapKey(letter, on: keyboard) }
        let composing = app.descendants(matching: .any)["composing"]
        XCTAssertEqual(composing.label.filter { $0.isLetter }, "nihao", "the composition: \(composing.label)")
        let composingShot = XCTAttachment(screenshot: app.screenshot())
        composingShot.name = "composing"
        composingShot.lifetime = .keepAlways
        add(composingShot)
        // The keyboard's candidates are above its keys, outside the keyboard element.
        let candidate = app.descendants(matching: .any)["你好"].firstMatch
        XCTAssertTrue(candidate.waitForExistence(timeout: 5), "no candidate 你好")
        let frame = candidate.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
        let wait = Date().addingTimeInterval(5)
        while composing.label != "" && Date() < wait { usleep(200_000) }
        XCTAssertEqual(composing.label, "", "the composition stayed after a candidate was chosen")
        sleep(1)
    }

    /// A key of the phone's keyboard tapped where it shows (this iOS gives its keys no hit point of their own).
    private func tapKey(_ name: String, on keyboard: XCUIElement) {
        let key = keyboard.keys[name]
        XCTAssertTrue(key.waitForExistence(timeout: 5), "no key \(name) on the keyboard")
        let frame = key.frame
        app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
    }

    private func openNetworkPage() {
        let controls = app.descendants(matching: .any)["rail_controls"]
        XCTAssertTrue(controls.waitForExistence(timeout: 10), "no rail")
        controls.tap()
        let tile = app.descendants(matching: .any)["tile_network"]
        XCTAssertTrue(tile.waitForExistence(timeout: 5), "no Network tile")
        sleep(1)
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
            reveal(element)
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
