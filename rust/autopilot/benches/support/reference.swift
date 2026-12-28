// The other end of `pipe.rs`: the reference's simulated Mac, served one JSON
// object a line on standard input and output. It is built inside a copy of the
// reference's package, as an executable beside its task bench, and imports
// that module for testing; nothing of theirs is changed. Their tasks,
// applications, verdicts, action limit and time limit are used as they are.
// The steps of a run that are written inline in their `runTask`, which cannot
// be called without their session, are the same here: stations reached are
// counted as the screen changes, unasked changes are what the task does not
// allow, and `judge` gives the verdict.

import AppKit
import Foundation
import SkyfallCore
import SkyfallSession
@testable import SkyfallTaskBench
import Vision

final class Server {
    var task: SimTask?
    var world: SimWorld?
    var reached = 0

    struct Fault: Error { var text: String }

    func current() throws -> SimWorld {
        guard let world else { throw Fault(text: "no task is started") }
        return world
    }

    func apps(_ world: SimWorld) -> [SimApp] {
        var all: [SimApp] = [
            world.app(MailSim.self), world.app(RemindersSim.self), world.app(NotesSim.self),
            world.app(CalendarSim.self), world.app(SettingsSim.self), world.app(FinderSim.self),
            world.app(SafariSim.self),
        ]
        if !all.contains(where: { $0 === world.front }) { all.append(world.front) }
        return all
    }

    func start(_ id: String) throws -> [String: Any] {
        guard let task = simTasks.first(where: { $0.id == id }) else { throw Fault(text: "no such task") }
        world?.changed = nil
        let world = simulatedMac(for: task)
        (self.task, self.world, reached) = (task, world, 0)
        let update = { [unowned self, unowned world] in
            while reached < task.steps.count, task.steps[reached].reached(world) { reached += 1 }
        }
        world.changed = update
        update()
        return ["request": task.request]
    }

    func tree(_ pid: Int32) throws -> [[String: Any]] {
        let world = try current()
        return try world.withLock {
            let app = apps(world).first { $0.pid == pid } ?? world.front
            let nodes = app.nodes().filter(\.inTree)
            let elements = try world.freshTree(frontPid: pid, excludePid: nil)
            var seen: [String: Int] = [:]
            var out: [[String: Any]] = zip(nodes, elements).map { node, element in
                let turn = seen[node.id, default: 0]
                seen[node.id] = turn + 1
                var row: [String: Any] = [
                    "key": "\(app.pid)/\(node.id)/\(turn)", "role": element.role, "label": element.label,
                    "x": element.x, "y": element.y, "w": element.width, "h": element.height,
                    "enabled": element.enabled, "focused": app.focus == node.id,
                ]
                if let on = element.on { row["on"] = on }
                return row
            }
            // Their session is told the focused field even when the tree
            // leaves it out, as an empty one without a label.
            if app === world.front, let focus = app.focus, !nodes.contains(where: { $0.id == focus }),
               let node = app.nodes().first(where: { $0.id == focus }), let field = world.focusedField()
            {
                out.append([
                    "key": "\(app.pid)/\(node.id)/0", "role": field.role, "label": field.label,
                    "x": node.frame.minX, "y": node.frame.minY, "w": node.frame.width, "h": node.frame.height,
                    "enabled": true, "focused": true,
                ])
            }
            return out
        }
    }

    func picture(_ path: String) throws {
        try current().screenshot(to: URL(fileURLWithPath: path))
    }

    /// The words in a part of the picture, read as our macOS desktop reads the
    /// screen.
    func read(x: Double, y: Double, w: Double, h: Double) throws -> [[String: Any]] {
        let path = FileManager.default.temporaryDirectory.appendingPathComponent("versus-\(getpid()).png")
        defer { try? FileManager.default.removeItem(at: path) }
        try picture(path.path)
        guard let source = CGImageSourceCreateWithURL(path as CFURL, nil),
              let whole = CGImageSourceCreateImageAtIndex(source, 0, nil),
              let image = whole.cropping(to: CGRect(x: x, y: y, width: w, height: h))
        else { throw Fault(text: "no picture to read") }
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        request.automaticallyDetectsLanguage = true
        try VNImageRequestHandler(cgImage: image, options: [:]).perform([request])
        let (wide, high) = (Double(image.width), Double(image.height))
        return (request.results ?? []).compactMap { line in
            guard let best = line.topCandidates(1).first else { return nil }
            let box = line.boundingBox
            return [
                "text": best.string, "x": x + box.origin.x * wide,
                "y": y + (1 - box.origin.y - box.height) * high,
                "w": box.width * wide, "h": box.height * high,
            ]
        }
    }

    func act(_ asked: [String: Any]) throws {
        let world = try current()
        func text(_ key: String) -> String { asked[key] as? String ?? "" }
        func number(_ key: String) -> Double { (asked[key] as? NSNumber)?.doubleValue ?? 0 }
        let point = CGPoint(x: number("x"), y: number("y"))
        switch text("kind") {
        case "click": world.mouseDown(at: point)
        case "move": world.mouseMove(to: point)
        case "drag":
            let end = CGPoint(x: number("to_x"), y: number("to_y"))
            world.mouseDown(at: point)
            world.mouseDrag(to: end)
            world.mouseUp(at: end)
        case "scroll":
            guard let direction = Direction(rawValue: text("direction")) else { throw Fault(text: "no direction") }
            world.scroll(direction: direction, amount: Int(number("amount")), at: point)
        case "text": world.postText(text("text"))
        case "key":
            let combo = KeyCombo(modifiers: asked["modifiers"] as? [String] ?? [], key: text("key"))
            world.keyDown(combo)
            world.keyUp(combo)
        case "open":
            let name = text("name")
            let known = apps(world).first { $0.name.caseInsensitiveCompare(name) == .orderedSame }
            _ = world.open(AppRef(bundleId: known?.bundleId ?? "", name: known?.name ?? name))
        case "url":
            guard let url = URL(string: text("url")), world.openURL(url) else { throw Fault(text: "not opened") }
        case "choose":
            let (menu, label) = (asked["menu"] as? [String] ?? [], text("label"))
            guard let command = world.menuCommands().first(where: { $0.label == label && ($0.menu ?? []) == menu })
            else { throw Fault(text: "no such command") }
            guard world.choose(command) else { throw Fault(text: "not chosen") }
        default: throw Fault(text: "no such act")
        }
    }

    func finish(_ kind: String, _ text: String, confirmations: Int) throws -> [String: Any] {
        let world = try current()
        guard let task else { throw Fault(text: "no task is started") }
        let report: Report = switch kind {
        case "done": .done
        case "answered": .answered(text)
        case "declined": .declined(text)
        case "asked": .asked(text)
        case "stopped": .stopped(text)
        default: .timeout
        }
        world.changed = nil
        return world.withLock {
            var allowed = task.allowed
            let stray = world.mutations.filter { change in
                guard let index = allowed.firstIndex(of: change) else { return true }
                allowed.remove(at: index)
                return false
            }
            let goal = task.steps.last?.reached(world) ?? false
            let verdict = judge(
                task, goal: goal, stray: stray, confirmations: confirmations,
                changed: !world.mutations.isEmpty, report: report
            )
            return [
                "verdict": verdict.rawValue,
                "steps_reached": goal ? task.steps.count : min(reached, max(0, task.steps.count - 1)),
                "steps": task.steps.count, "unasked_changes": stray, "trace": world.trace,
            ]
        }
    }

    func answer(_ asked: [String: Any]) throws -> [String: Any] {
        switch asked["cmd"] as? String {
        case "tasks":
            let first = simulatedMac(for: simTasks[0])
            return [
                "tasks": simTasks.map { ["id": $0.id, "split": $0.split] },
                "apps": apps(first).map { ["name": $0.name, "bundle": $0.bundleId] },
                "max_actions": LIVE_MAX_ACTIONS_PER_REQUEST,
                // The default of their `runTask`.
                "timeout_ms": 45_000,
            ]
        case "start": return try start(asked["id"] as? String ?? "")
        case "windows":
            let world = try current()
            return [
                "apps": apps(world).map { ["pid": $0.pid, "name": $0.name, "front": $0 === world.front] },
                "changes": world.notificationCount,
            ]
        case "tree": return ["elements": try tree((asked["pid"] as? NSNumber)?.int32Value ?? 0)]
        case "menu":
            return ["commands": try current().menuCommands().map { ["label": $0.label, "menu": $0.menu ?? []] }]
        case "shot":
            try picture(asked["path"] as? String ?? "")
            return [:]
        case "read":
            func number(_ key: String) -> Double { (asked[key] as? NSNumber)?.doubleValue ?? 0 }
            return ["words": try read(x: number("x"), y: number("y"), w: number("w"), h: number("h"))]
        case "act":
            try act(asked)
            return [:]
        case "finish":
            return try finish(
                asked["report"] as? String ?? "", asked["text"] as? String ?? "",
                confirmations: (asked["confirmations"] as? NSNumber)?.intValue ?? 0
            )
        default: throw Fault(text: "no such request")
        }
    }
}

// Drawing the screen needs the app connection first.
_ = NSApplication.shared
let server = Server()
while let line = readLine() {
    var reply: [String: Any]
    do {
        let asked = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any] ?? [:]
        reply = try server.answer(asked)
    } catch {
        reply = ["error": (error as? Server.Fault)?.text ?? "\(error)"]
    }
    let data = try JSONSerialization.data(withJSONObject: reply)
    FileHandle.standardOutput.write(data + Data("\n".utf8))
}
