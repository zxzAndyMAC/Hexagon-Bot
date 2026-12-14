// Off-screen instrumentation only. This process owns no AX client.
import AppKit
import SwiftUI

final class Model: NSObject, ObservableObject {
  @Published var counter: UInt64 = 0
  @objc func press() { counter += 1 }
}
struct SwiftButton: View {
  @ObservedObject var model: Model
  let identifier: String
  var body: some View {
    Button("Fixture") { model.press() }.accessibilityIdentifier(identifier)
  }
}

final class Host {
  let app = NSApplication.shared
  let model = Model()
  let panel: NSPanel
  let field = NSTextField()
  let swift: Bool
  let token = UInt64.random(in: 1...UInt64.max)
  let buttonId = UInt64.random(in: 1...UInt64.max)
  let fieldId = UInt64.random(in: 1...UInt64.max)
  let rect: NSRect
  let parent = getppid()
  init(swift: Bool) {
    self.swift = swift
    guard app.setActivationPolicy(.prohibited),
      let left = NSScreen.screens.map({ $0.frame.minX }).min()
    else { exit(1) }
    rect = NSRect(x: left - 1024, y: 80, width: 300, height: 170)
    panel = NSPanel(
      contentRect: rect, styleMask: [.borderless, .nonactivatingPanel],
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
        rootView: SwiftButton(model: model, identifier: "button-\(buttonId)"))
    } else {
      let button = NSButton(frame: NSRect(x: 48, y: 85, width: 200, height: 32))
      button.title = "Fixture"
      button.target = model
      button.action = #selector(Model.press)
      button.setAccessibilityIdentifier("button-\(buttonId)")
      // Explicit app-defined subroles. Roles, focused, enabled, actions
      // and the value setter remain the framework's implementations.
      button.setAccessibilitySubrole(.init(rawValue: "HexActionButton"))
      field.frame = NSRect(x: 14, y: 20, width: 272, height: 28)
      field.setAccessibilityIdentifier("field-\(fieldId)")
      field.setAccessibilitySubrole(.init(rawValue: "HexPlainText"))
      panel.contentView?.addSubview(button)
      panel.contentView?.addSubview(field)
    }
    panel.setFrame(rect, display: false)
  }
  func safe() -> Bool {
    let screens = NSScreen.screens
    return parent > 1 && parent == getppid() && app.activationPolicy() == .prohibited
      && !app.isActive && !panel.isKeyWindow && !panel.isMainWindow && panel.ignoresMouseEvents
      && panel.frame == rect && !screens.isEmpty
      && !screens.contains(where: { $0.frame.intersects(rect) })
  }
  func respond(_ cmd: String) {
    guard safe(), panel.isVisible else { exit(2) }
    if cmd == "state" {
      emit("\(getpid()) \(token) \(panel.windowNumber) \(buttonId) \(fieldId) \(model.counter)")
    } else if !swift, cmd.hasPrefix("equal "), field.isEditable,
      field.accessibilitySubrole()?.rawValue == "HexPlainText"
    {
      // The sole value read. No secure or user-controlled field exists
      // in this fixture. Return only exact UTF-8 equality, never text.
      emit(field.stringValue.utf8.elementsEqual(cmd.dropFirst(6).utf8) ? "yes" : "no")
    } else {
      exit(3)
    }
  }
  func run() {
    DispatchQueue.main.async {
      guard self.safe() else { exit(4) }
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
