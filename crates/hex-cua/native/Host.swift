// Off-screen instrumentation only. This process owns no AX client.
import AppKit
import SwiftUI

// Shared between the publisher, host readback and the AX client. Never
// infer one of these subroles when the observed attribute is missing.
enum FixtureRole: String, CaseIterable {
  case kitButton = "HexActionButton"
  case swiftButton = "HexSwiftActionButton"
  case plain = "HexPlainText"
  var role: NSAccessibility.Role { self == .plain ? .textField : .button }
  var subrole: NSAccessibility.Subrole { .init(rawValue: rawValue) }
  func matches(_ view: NSView, _ identifier: String) -> Bool {
    view.isAccessibilityElement() && view.accessibilityIdentifier() == identifier
      && view.accessibilityRole() == role && view.accessibilitySubrole() == subrole
  }
}

// Only the representation is custom. This view has no target/action or
// access to the counter. AXPress invokes the SwiftUI Button configuration.
final class PressSurface: NSView {
  var trigger: (() -> Void)?
  override func accessibilityPerformPress() -> Bool {
    guard let trigger, let window, !window.isKeyWindow, window.ignoresMouseEvents,
      !NSApp.isActive, isAccessibilityEnabled(), !isAccessibilityFocused()
    else { return false }
    trigger()
    return true
  }
}
final class SurfaceRef {
  weak var view: PressSurface?
}
struct PressRepresentation: NSViewRepresentable {
  let identifier: String
  let surface: SurfaceRef
  let configuration: PrimitiveButtonStyleConfiguration
  func makeNSView(context: Context) -> PressSurface {
    let view = PressSurface()
    view.setAccessibilityElement(true)
    view.setAccessibilityIdentifier(identifier)
    view.setAccessibilityRole(FixtureRole.swiftButton.role)
    view.setAccessibilitySubrole(FixtureRole.swiftButton.subrole)
    view.setAccessibilityLabel("Fixture")
    return view
  }
  func updateNSView(_ view: PressSurface, context: Context) {
    surface.view = view
    view.setAccessibilityEnabled(context.environment.isEnabled)
    view.trigger = { configuration.trigger() }
  }
  static func dismantleNSView(_ view: PressSurface, coordinator: ()) {
    view.trigger = nil
  }
}
struct FixtureStyle: PrimitiveButtonStyle {
  let identifier: String
  let surface: SurfaceRef
  func makeBody(configuration: Configuration) -> some View {
    PressRepresentation(identifier: identifier, surface: surface, configuration: configuration)
      .frame(width: 200, height: 32)
      .overlay(configuration.label.accessibilityHidden(true))
  }
}

final class Model: NSObject, ObservableObject {
  @Published var counter: UInt64 = 0
  @objc func press() { counter += 1 }
}
struct SwiftButton: View {
  @ObservedObject var model: Model
  let identifier: String
  let surface: SurfaceRef
  var body: some View {
    Button("Fixture") { model.press() }.buttonStyle(
      FixtureStyle(identifier: identifier, surface: surface))
  }
}

// Accessory permits window creation, but does not itself prevent activation.
final class FixturePanel: NSPanel {
  override var canBecomeKey: Bool { false }
  override var canBecomeMain: Bool { false }
}

struct PanelGuard {
  static let policy = NSApplication.ActivationPolicy.accessory
  static let style: NSWindow.StyleMask = [.borderless, .nonactivatingPanel]
  let rect: NSRect
  let front: pid_t
  let cursor: CGPoint

  struct Sample {
    var policy: NSApplication.ActivationPolicy
    var style: NSWindow.StyleMask
    var active, key, main, ignoresMouse: Bool
    var frame: NSRect
    var screens: [NSRect]
    var front: pid_t?
    var cursor: CGPoint?
  }

  func accepts(_ live: Sample) -> Bool {
    live.policy == Self.policy && live.style == Self.style && !live.active && !live.key
      && !live.main && live.ignoresMouse && live.front == front && live.cursor == cursor
      && live.frame == rect && !live.screens.isEmpty
      && live.screens.allSatisfy { !$0.isEmpty && !$0.intersects(rect) }
  }
}

final class Host {
  let app = NSApplication.shared
  let model = Model()
  let surface = SurfaceRef()
  weak var kitButton: NSButton?
  let panel: FixturePanel
  let field = NSTextField()
  let swift: Bool
  let token = UInt64.random(in: 1...UInt64.max)
  let buttonId = UInt64.random(in: 1...UInt64.max)
  let fieldId = UInt64.random(in: 1...UInt64.max)
  let safety: PanelGuard
  let parent = getppid()
  init(swift: Bool) {
    self.swift = swift
    // The observer lives for this single-use process. Abort without trying
    // to activate another application or restore the user's focus.
    _ = NotificationCenter.default.addObserver(
      forName: NSApplication.willBecomeActiveNotification, object: app, queue: nil
    ) { _ in exit(8) }
    guard !app.isActive,
      let front = NSWorkspace.shared.frontmostApplication?.processIdentifier,
      front > 0, front != getpid(),
      let cursor = CGEvent(source: nil)?.location, cursor.x.isFinite, cursor.y.isFinite,
      app.setActivationPolicy(PanelGuard.policy), app.activationPolicy() == PanelGuard.policy,
      !app.isActive, let left = NSScreen.screens.map({ $0.frame.minX }).min(), left.isFinite
    else { exit(1) }
    let rect = NSRect(x: left - 1024, y: 80, width: 300, height: 170)
    safety = PanelGuard(rect: rect, front: front, cursor: cursor)
    panel = FixturePanel(
      contentRect: rect, styleMask: PanelGuard.style,
      backing: .buffered, defer: false)
    panel.ignoresMouseEvents = true
    panel.hidesOnDeactivate = false
    panel.hasShadow = false
    panel.animationBehavior = .none
    panel.isReleasedWhenClosed = false
    panel.isExcludedFromWindowsMenu = true
    panel.collectionBehavior = [.ignoresCycle, .transient]
    panel.setAccessibilityIdentifier("panel-\(token)")
    if swift {
      panel.contentView = NSHostingView(
        rootView: SwiftButton(model: model, identifier: "button-\(buttonId)", surface: surface))
    } else {
      let button = NSButton(frame: NSRect(x: 48, y: 85, width: 200, height: 32))
      button.title = "Fixture"
      button.target = model
      button.action = #selector(Model.press)
      button.setAccessibilityIdentifier("button-\(buttonId)")
      // Explicit app-defined subroles. Roles, focused, enabled, actions
      // and the value setter remain the framework's implementations.
      button.setAccessibilitySubrole(FixtureRole.kitButton.subrole)
      kitButton = button
      field.frame = NSRect(x: 14, y: 20, width: 272, height: 28)
      field.setAccessibilityIdentifier("field-\(fieldId)")
      field.setAccessibilitySubrole(FixtureRole.plain.subrole)
      panel.contentView?.addSubview(button)
      panel.contentView?.addSubview(field)
    }
    panel.setFrame(rect, display: false)
  }
  func safe(ordered: Bool = true) -> Bool {
    parent > 1 && parent == getppid() && panel.isVisible == ordered
      && !panel.canBecomeKey && !panel.canBecomeMain
      && safety.accepts(
        .init(
          policy: app.activationPolicy(), style: panel.styleMask, active: app.isActive,
          key: panel.isKeyWindow, main: panel.isMainWindow, ignoresMouse: panel.ignoresMouseEvents,
          frame: panel.frame, screens: NSScreen.screens.map(\.frame),
          front: NSWorkspace.shared.frontmostApplication?.processIdentifier,
          cursor: CGEvent(source: nil)?.location))
  }
  func respond(_ cmd: String) {
    guard safe() else { exit(2) }
    // Re-read the actual published properties of the mounted view. An
    // absent or stale representation cannot complete the host handshake.
    let button: NSView? = swift ? surface.view : kitButton
    let contract: FixtureRole = swift ? .swiftButton : .kitButton
    guard let button, button.window === panel,
      contract.matches(button, "button-\(buttonId)"),
      !swift || surface.view?.trigger != nil,
      swift || FixtureRole.plain.matches(field, "field-\(fieldId)")
    else { exit(7) }
    if cmd == "state" {
      emit("\(getpid()) \(token) \(panel.windowNumber) \(buttonId) \(fieldId) \(model.counter)")
    } else if !swift, cmd.hasPrefix("equal "), field.isEditable,
      FixtureRole.plain.matches(field, "field-\(fieldId)")
    {
      // The sole value read. No secure or user-controlled field exists
      // in this fixture. Return only exact UTF-8 equality, never text.
      emit(field.stringValue.utf8.elementsEqual(cmd.utf8.dropFirst(6)) ? "yes" : "no")
    } else {
      exit(3)
    }
  }
  func run() {
    DispatchQueue.main.async {
      guard self.safe(ordered: false) else { exit(4) }
      self.panel.orderBack(nil)
      guard self.safe() else {
        self.panel.orderOut(nil)
        exit(5)
      }
      self.panel.displayIfNeeded()
      self.respond("state")
      _ = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in
        if !self.safe() {
          self.panel.orderOut(nil)
          exit(6)
        }
      }
      DispatchQueue.global().async {
        while let line = readLine() { DispatchQueue.main.async { self.respond(line) } }
        DispatchQueue.main.async {
          self.panel.orderOut(nil)
          exit(0)
        }
      }
    }
    app.run()
  }
}
