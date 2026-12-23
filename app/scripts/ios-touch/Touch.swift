import XCTest

/// One touch on the simulator, named by the TOUCH variable. simctl can press nothing, and a
/// UI test can press the system's own prompt, its notices and its home screen.
///
/// - `alert <button>` presses a button of the system's prompt.
/// - `sheet <button>` presses a button of a sheet over canopy, such as Save.
/// - `away` pulls a sheet over canopy down and off the screen, which is how one is cancelled.
/// - `note <words>` opens the list of notices and opens canopy's whose words include these.
/// - `home` goes to the home screen.
/// - `badge` goes to the home screen and prints what the canopy icon's badge says.
final class Touch: XCTestCase {
  let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")

  override func setUp() {
    continueAfterFailure = false
  }

  func testTouch() throws {
    let asked = ProcessInfo.processInfo.environment["TOUCH"] ?? ""
    let parts = asked.split(separator: " ", maxSplits: 1).map(String.init)
    let words = parts.count > 1 ? parts[1] : ""
    switch parts.first {
    case "alert":
      press(system.alerts.buttons[words])
    case "sheet":
      let canopy = XCUIApplication(bundleIdentifier: "ca.beric.canopy")
      let button = canopy.buttons[words].firstMatch
      XCTAssert(button.waitForExistence(timeout: 10), "nothing to press\n\(canopy.debugDescription)")
      button.tap()
      XCTAssert(button.waitForNonExistence(timeout: 10), "the sheet stayed\n\(canopy.debugDescription)")
    case "away":
      let canopy = XCUIApplication(bundleIdentifier: "ca.beric.canopy")
      let bar = canopy.navigationBars.firstMatch
      XCTAssert(bar.waitForExistence(timeout: 10), "no sheet\n\(canopy.debugDescription)")
      bar.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.1)).press(
        forDuration: 0.1, thenDragTo: canopy.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.98)),
        withVelocity: .fast, thenHoldForDuration: 0)
    case "note":
      let notes = system.descendants(matching: .any).matching(identifier: "NotificationShortLookView")
      let named = notes.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
      let ours = notes.matching(NSPredicate(format: "label BEGINSWITH[c] 'canopy,'")).firstMatch
      // One pull in a few does not open the list, so pull again.
      for _ in 0..<3 {
        home()
        drag(from: CGVector(dx: 0.3, dy: 0.002), to: CGVector(dx: 0.3, dy: 0.95))
        if ours.waitForExistence(timeout: 3) { break }
      }
      XCTAssert(ours.exists, "canopy has no notice in the list\n\(system.debugDescription)")
      // An iPhone Duo folds the list into a count at the foot of its screen. A pull up opens it.
      if !ours.isHittable {
        drag(from: CGVector(dx: 0.4, dy: 0.85), to: CGVector(dx: 0.4, dy: 0.3))
      }
      // The list starts as a pile, and an app's notices stand as one: a press opens a pile.
      // A press on a notice in this list only shows that a swipe to the right opens it.
      let canopy = XCUIApplication(bundleIdentifier: "ca.beric.canopy")
      for _ in 0..<4 where canopy.state != .runningForeground {
        let one = named.exists ? named : ours
        one.tap()
        guard named.exists, !named.label.contains("Grouped") else { continue }
        named.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.5)).press(
          forDuration: 0.05, thenDragTo: named.coordinate(withNormalizedOffset: CGVector(dx: 1.1, dy: 0.5)),
          withVelocity: .fast, thenHoldForDuration: 0)
        _ = canopy.wait(for: .runningForeground, timeout: 3)
      }
      XCTAssertEqual(canopy.state, .runningForeground, "canopy did not come up")
    case "home":
      home()
    case "badge":
      home()
      let icon = system.icons["canopy"].firstMatch
      XCTAssert(icon.waitForExistence(timeout: 10), "no canopy icon on the home screen")
      // An icon has a value only on the page of the home screen that shows. An iPhone Duo's
      // simulator calls no icon there hittable, and past the last page is the App Library,
      // whose icons have none, so a value ends the search too.
      func badge() -> String { icon.value as? String ?? "" }
      for _ in 0..<3 where badge().isEmpty && !icon.isHittable {
        system.swipeLeft()
      }
      print("TOUCH-BADGE \(badge().isEmpty ? "none" : badge())")
    default:
      XCTFail("TOUCH names no touch: \(asked)")
    }
  }

  /// The home button does nothing on the simulator of an iPhone Duo, the one with two
  /// screens. Bringing the home screen to the front does the same there.
  private func home() {
    if XCUIScreen.screens.count > 1 {
      system.activate()
    } else {
      XCUIDevice.shared.press(.home)
    }
  }

  private func press(_ element: XCUIElement) {
    XCTAssert(element.waitForExistence(timeout: 10), "nothing to press\n\(system.debugDescription)")
    element.tap()
  }

  private func drag(from: CGVector, to: CGVector) {
    system.coordinate(withNormalizedOffset: from).press(
      forDuration: 0.1, thenDragTo: system.coordinate(withNormalizedOffset: to),
      withVelocity: .slow, thenHoldForDuration: 0.1)
  }
}
