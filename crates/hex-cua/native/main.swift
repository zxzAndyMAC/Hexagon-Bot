// The controller has no "attach" mode. Its only application AX element is
// created from the direct child of this exact embedded executable.
import AppKit
import ApplicationServices

func emit(_ line: String) { FileHandle.standardOutput.write(Data((line + "\n").utf8)) }
enum Failure: String, Error {
  case permission, identity, bounds, offline, unsupported, role, subrole, focus, sensitive,
    disturbed, drift, disabled, timeout, cannotComplete, ax, malformed
}
func check(_ result: AXError, _ missing: Failure = .ax) throws {
  switch result {
  case .success: return
  case .notImplemented: throw Failure.unsupported
  case .apiDisabled: throw Failure.permission
  case .cannotComplete: throw Failure.cannotComplete
  case .invalidUIElement: throw Failure.offline
  case .noValue, .attributeUnsupported: throw missing
  default: throw Failure.ax
  }
}
func attr(_ e: AXUIElement, _ key: String, _ missing: Failure = .ax) throws -> CFTypeRef {
  var value: CFTypeRef?
  try check(AXUIElementCopyAttributeValue(e, key as CFString, &value), missing)
  guard let value else { throw missing }
  return value
}
func element(_ v: CFTypeRef, _ failure: Failure) throws -> AXUIElement {
  guard CFGetTypeID(v) == AXUIElementGetTypeID() else { throw failure }
  return v as! AXUIElement
}
func pid(_ e: AXUIElement) throws -> pid_t {
  var id: pid_t = 0
  try check(AXUIElementGetPid(e, &id))
  guard id > 0 else { throw Failure.identity }
  return id
}
func boolean(_ e: AXUIElement, _ key: String, _ missing: Failure) throws -> Bool {
  let v = try attr(e, key, missing)
  guard CFGetTypeID(v) == CFBooleanGetTypeID(), let b = v as? Bool else { throw missing }
  return b
}
func rect(_ e: AXUIElement) throws -> CGRect {
  let v = try attr(e, kAXPositionAttribute)
  let s = try attr(e, kAXSizeAttribute)
  var origin = CGPoint.zero
  var size = CGSize.zero
  guard CFGetTypeID(v) == AXValueGetTypeID(), CFGetTypeID(s) == AXValueGetTypeID(),
    AXValueGetValue(v as! AXValue, .cgPoint, &origin),
    AXValueGetValue(s as! AXValue, .cgSize, &size),
    origin.x.isFinite, origin.y.isFinite, size.width.isFinite, size.height.isFinite,
    size.width > 0, size.height > 0
  else { throw Failure.bounds }
  return CGRect(origin: origin, size: size)
}

final class Desktop {
  let system = AXUIElementCreateSystemWide()
  var front: pid_t?
  var cursor: CGPoint?
  var focus: AXUIElement?
  var samples = 0, completed = 0, maxGap: UInt64 = 0, last: UInt64?
  var trusted = false, stable = true
  // The first sample contains only fixed stage codes, AXError raw values
  // (or "-" where no AX message is sent) and monotonic durations.
  private var trace: [String] = []
  func preflight() throws {
    defer { emit("preflight \(completed == 1) " + trace.joined(separator: " ")) }
    try measured("budget") { code in
      code = AXUIElementSetMessagingTimeout(system, 0.25)
      guard let code else { throw Failure.ax }
      try check(code)
    }
    try sample()
  }
  private func measured<T>(_ stage: String, _ work: (inout AXError?) throws -> T) rethrows -> T {
    let start = DispatchTime.now().uptimeNanoseconds
    var code: AXError?
    defer {
      if completed == 0 {
        let duration = (DispatchTime.now().uptimeNanoseconds - start) / 1000
        let ax = code.map { String($0.rawValue) } ?? "-"
        trace.append("\(stage),\(ax),\(duration)")
      }
    }
    return try work(&code)
  }
  private func reference(_ stage: String, _ key: String) throws -> AXUIElement {
    try measured(stage) { code in
      var value: CFTypeRef?
      let result = AXUIElementCopyAttributeValue(system, key as CFString, &value)
      code = result
      try check(result, .focus)
      guard let value else { throw Failure.focus }
      return try element(value, .focus)
    }
  }
  private func owner(_ stage: String, _ e: AXUIElement) throws {
    try measured(stage) { code in
      var id: pid_t = 0
      let result = AXUIElementGetPid(e, &id)
      code = result
      try check(result)
      guard id > 0, id == front else {
        stable = false
        throw Failure.disturbed
      }
    }
  }
  func sample() throws {
    let now = DispatchTime.now().uptimeNanoseconds
    if let last { maxGap = max(maxGap, now - last) }
    last = now
    samples += 1
    try measured("trust") { _ in
      let prompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
      trusted = AXIsProcessTrustedWithOptions([prompt: false] as CFDictionary)
      guard trusted else { throw Failure.permission }
    }
    try measured("front") { _ in
      guard let f = NSWorkspace.shared.frontmostApplication?.processIdentifier,
        f > 0, front == nil || front == f
      else {
        stable = false
        throw Failure.disturbed
      }
      front = f
    }
    try measured("cursor") { _ in
      guard let c = CGEvent(source: nil)?.location, c.x.isFinite, c.y.isFinite,
        cursor == nil || cursor == c
      else {
        stable = false
        throw Failure.disturbed
      }
      cursor = c
    }
    // Opaque references only. Never inspect attributes of the user's
    // focused element, its ancestors, text, titles or children.
    let a = try reference("appRef", kAXFocusedApplicationAttribute)
    try owner("appOwner", a)
    let target = try reference("focusRef", kAXFocusedUIElementAttribute)
    try owner("focusOwner", target)
    try measured("pin") { _ in
      if let focus, !CFEqual(focus, target) {
        stable = false
        throw Failure.disturbed
      }
      focus = target
    }
    completed += 1
  }
}

enum Kind: String { case button, field }
struct Identity: Equatable {
  let pid: pid_t, launch: UInt64, window: UInt64, button: UInt64, field: UInt64
}
final class Child {
  let process = Process(), input = Pipe(), output = Pipe()
  var identity: Identity?
  var started = false
  var launchAttempted = false
  func start(_ swift: Bool) throws {
    guard let own = Bundle.main.executableURL else { throw Failure.identity }
    process.executableURL = own
    process.arguments = ["host", swift ? "swift" : "kit"]
    process.standardInput = input
    process.standardOutput = output
    launchAttempted = true
    try process.run()
    started = true
    _ = try state(initial: true)
  }
  func rpc(_ cmd: String?) throws -> String {
    guard process.isRunning else { throw Failure.offline }
    if let cmd { try input.fileHandleForWriting.write(contentsOf: Data((cmd + "\n").utf8)) }
    let file = output.fileHandleForReading
    var p = pollfd(fd: file.fileDescriptor, events: Int16(POLLIN), revents: 0)
    let ready = poll(&p, 1, cmd == nil ? 800 : 250)
    guard ready > 0 else { throw ready == 0 ? Failure.timeout : Failure.offline }
    let data = file.availableData
    guard process.isRunning, data.count <= 256, data.last == 10,
      let line = String(data: data.dropLast(), encoding: .utf8)
    else { throw Failure.offline }
    return line
  }
  func state(initial: Bool = false) throws -> UInt64 {
    let v = try rpc(initial ? nil : "state").split(separator: " ", omittingEmptySubsequences: false)
    guard v.count == 6, let id = pid_t(v[0]), id == process.processIdentifier, id > 0,
      let launch = UInt64(v[1]), launch > 0, let win = UInt64(v[2]), win > 0,
      let b = UInt64(v[3]), let f = UInt64(v[4]), b != f, b > 0, f > 0, let n = UInt64(v[5])
    else { throw Failure.identity }
    let observed = Identity(pid: id, launch: launch, window: win, button: b, field: f)
    guard initial || identity == observed else { throw Failure.drift }
    identity = observed
    return n
  }
  func close() -> Bool {
    guard started else { return !launchAttempted }
    try? input.fileHandleForWriting.close()
    for _ in 0..<80 {
      if !process.isRunning {
        process.waitUntilExit()
        return process.terminationStatus == 0
      }
      usleep(10000)
    }
    if process.isRunning { process.terminate() }
    process.waitUntilExit()
    return false
  }
}

final class Adapter {
  let child = Child(), desktop = Desktop()
  let swift: Bool
  var window: AXUIElement?
  var pins: [Kind: AXUIElement] = [:]
  var selected: Kind?
  var dispatches = 0
  init(swift: Bool) { self.swift = swift }

  func start() throws {
    try desktop.preflight()
    try child.start(swift)
    try desktop.sample()
  }
  func find(
    _ root: AXUIElement, _ id: pid_t, _ name: String, _ depth: Int, _ remaining: inout Int,
    _ matches: inout [AXUIElement]
  ) throws {
    guard depth <= 6, remaining > 0, try pid(root) == id else { throw Failure.bounds }
    remaining -= 1
    var identifier: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(root, kAXIdentifierAttribute as CFString, &identifier)
    if error == .success {
      guard let found = identifier as? String else { throw Failure.identity }
      if found == name {
        matches.append(root)
        return
      }
    } else if error != .noValue && error != .attributeUnsupported {
      try check(error)
    }
    var count = 0
    let result = AXUIElementGetAttributeValueCount(root, kAXChildrenAttribute as CFString, &count)
    if result == .noValue || result == .attributeUnsupported { return }
    try check(result)
    guard count >= 0, count <= remaining else { throw Failure.bounds }
    if count == 0 { return }
    var list: CFArray?
    try check(
      AXUIElementCopyAttributeValues(root, kAXChildrenAttribute as CFString, 0, count, &list))
    guard let children = list as? [AXUIElement], children.count == count else {
      throw Failure.identity
    }
    for e in children { try find(e, id, name, depth + 1, &remaining, &matches) }
  }

  // Only metadata on our sole offscreen panel. No AXValue read.
  func inspect(_ kind: Kind) throws -> (
    element: AXUIElement, role: String, sub: String, focused: Bool, enabled: Bool, inside: Bool,
    owned: Bool
  ) {
    guard !swift || kind == .button else { throw Failure.unsupported }
    try desktop.sample()
    _ = try child.state()
    guard let owner = child.identity, owner.pid != desktop.front, child.process.isRunning else {
      throw Failure.identity
    }
    let app = AXUIElementCreateApplication(owner.pid)
    guard try pid(app) == owner.pid,
      let windows = try attr(app, kAXWindowsAttribute) as? [AXUIElement],
      windows.count == 1, let w = windows.first, try pid(w) == owner.pid,
      try attr(w, kAXIdentifierAttribute) as? String == "panel-\(owner.launch)",
      window.map({ CFEqual($0, w) }) ?? true
    else { throw Failure.identity }
    window = w
    let name = kind == .button ? "button-\(owner.button)" : "field-\(owner.field)"
    var remaining = 32
    var matches = [AXUIElement]()
    try find(w, owner.pid, name, 0, &remaining, &matches)
    guard matches.count == 1, let e = matches.first,
      pins[kind].map({ CFEqual($0, e) }) ?? true,
      CFEqual(try element(attr(e, kAXWindowAttribute), .identity), w)
    else { throw Failure.drift }
    guard let role = try attr(e, kAXRoleAttribute, .role) as? String,
      role == (kind == .button ? kAXButtonRole : kAXTextFieldRole)
    else { throw Failure.role }
    let sub = try attr(e, kAXSubroleAttribute, .subrole) as? String
    if sub == kAXSecureTextFieldSubrole { throw Failure.sensitive }
    let expected: FixtureRole = kind == .field ? .plain : (swift ? .swiftButton : .kitButton)
    guard let sub, sub == expected.rawValue else {
      throw Failure.subrole
    }
    let focused = try boolean(e, kAXFocusedAttribute, .focus)
    guard !focused else { throw Failure.disturbed }
    let enabled = try boolean(e, kAXEnabledAttribute, .disabled)
    guard enabled else { throw Failure.disabled }
    let inside = try rect(w).contains(rect(e))
    guard inside else { throw Failure.bounds }
    if kind == .field {
      var settable: DarwinBoolean = false
      try check(AXUIElementIsAttributeSettable(e, kAXValueAttribute as CFString, &settable))
      guard settable.boolValue else { throw Failure.disabled }
    } else {
      var names: CFArray?
      try check(AXUIElementCopyActionNames(e, &names))
      guard let names = names as? [String], names.contains(kAXPressAction) else {
        throw Failure.disabled
      }
    }
    pins[kind] = e
    try desktop.sample()
    let owned =
      child.process.isRunning && owner.pid == child.process.processIdentifier
      && owner == child.identity
    guard owned else { throw Failure.identity }
    return (e, role, sub, focused, enabled, inside, owned)
  }
  func command(_ line: String) throws {
    if line.hasPrefix("observe "), let kind = Kind(rawValue: String(line.dropFirst(8))) {
      let observed = try inspect(kind)
      selected = kind
      guard let owner = child.identity, let front = desktop.front, let cursor = desktop.cursor,
        let focus = desktop.focus
      else { throw Failure.focus }
      let id = kind == .button ? owner.button : owner.field
      let role = "\(observed.role) \(observed.sub)"
      let app = swift ? "swift" : "kit"
      emit(
        "observed \(app) \(role) \(owner.pid) \(owner.launch) \(owner.window) \(id) \(front) \(cursor.x.bitPattern) \(cursor.y.bitPattern) \(CFHash(focus)) \(observed.focused) \(observed.enabled) \(observed.inside) \(observed.owned) \(desktop.trusted)"
      )
      return
    }
    guard let kind = selected else { throw Failure.malformed }
    if line == "count" && kind == .button {
      let count = try child.state()
      try desktop.sample()
      emit("counter \(count)")
    } else if line.hasPrefix("equal ") && kind == .field && !swift {
      _ = try inspect(kind)
      let result = try child.rpc(line)
      guard result == "yes" || result == "no" else { throw Failure.malformed }
      try desktop.sample()
      emit(result)
    } else if line == "prepare" {
      let e = try inspect(kind).element
      emit("ready")
      guard let request = readLine() else { return }
      let sequence = dispatches + 1
      let prefix = "\(sequence) "
      guard request.hasPrefix(prefix) else { throw Failure.malformed }
      let go = String(request.dropFirst(prefix.count))
      // The only negative acknowledgement is before either AX write call.
      // Stop the command loop after this proof, including on focus loss.
      do {
        try desktop.sample()
        guard child.process.isRunning else { throw Failure.offline }
      } catch let refusal as Failure {
        emit("unsent \(sequence) \(refusal.rawValue)")
        throw End.refused
      }
      selected = nil
      let code: AXError
      if kind == .button && go == "press" {
        dispatches += 1
        code = AXUIElementPerformAction(e, kAXPressAction as CFString)
      } else if kind == .field && !swift && go.hasPrefix("set ") && go.utf8.count <= 516 {
        dispatches += 1
        code = AXUIElementSetAttributeValue(
          e, kAXValueAttribute as CFString,
          String(decoding: go.utf8.dropFirst(4), as: UTF8.self) as CFString)
      } else {
        throw Failure.malformed
      }
      // Return the actual code classification. The engine still requires
      // a new observation and an independent business-side confirmation.
      do {
        try check(code)
        emit("sent \(sequence) ok")
      } catch let error as Failure { emit("sent \(sequence) \(error.rawValue)") }
    } else {
      throw Failure.malformed
    }
  }
  private enum End: Error { case refused }
  func run() {
    do {
      try start()
      emit("opened")
      while let cmd = readLine(), cmd != "close" { try command(cmd) }
    } catch End.refused {
      // Negative dispatch receipt already emitted.
    } catch let error as Failure {
      emit("error \(error.rawValue)")
    } catch { emit("error offline") }
    let closed = child.close()
    emit(
      "closed \(closed) \(child.started) \(desktop.trusted) \(desktop.focus != nil) \(desktop.front != nil) \(desktop.cursor != nil) \(desktop.stable) \(desktop.samples) \(desktop.completed) \(desktop.maxGap/1000) \(dispatches)"
    )
  }
}

signal(SIGPIPE, SIG_IGN)
let args = CommandLine.arguments
// Exercise the production policy and predicate using values only. Never
// construct an application, panel, event, AX object or actual screen here.
if args.count == 2 && args[1] == "panel-contract" {
  let frame = NSRect(x: -1024, y: 80, width: 300, height: 170)
  let screen = NSRect(x: 0, y: 0, width: 1280, height: 720)
  let safety = PanelGuard(rect: frame, front: 1, cursor: .zero)
  let valid = PanelGuard.Sample(
    policy: .accessory, style: [.borderless, .nonactivatingPanel],
    active: false, key: false, main: false, ignoresMouse: true,
    frame: frame, screens: [screen], front: 1, cursor: .zero)
  guard safety.accepts(valid) else { exit(1) }
  let changes: [(inout PanelGuard.Sample) -> Void] = [
    { $0.policy = .prohibited }, { $0.policy = .regular }, { $0.style = .borderless },
    { $0.active = true }, { $0.key = true }, { $0.main = true }, { $0.ignoresMouse = false },
    { $0.frame.origin.x += 1 }, { $0.screens = [] }, { $0.screens.append(frame) },
    { $0.front = nil }, { $0.front = 2 }, { $0.cursor = nil }, { $0.cursor = CGPoint(x: 1, y: 1) },
  ]
  for change in changes {
    var invalid = valid
    change(&invalid)
    guard !safety.accepts(invalid) else { exit(2) }
  }
  emit("panel-contract \(changes.count)")
  exit(0)
}
if args.count == 2 && args[1] == "contract" {
  for item in FixtureRole.allCases { emit("\(item.role.rawValue) \(item.rawValue)") }
  exit(0)
}
guard args.count == 3, ["swift", "kit"].contains(args[2]) else { exit(1) }
let swift = args[2] == "swift"
switch args[1] {
case "host": Host(swift: swift).run()
case "controller": Adapter(swift: swift).run()
default: exit(1)
}
