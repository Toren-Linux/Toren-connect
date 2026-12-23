import AVFoundation
import SwiftUI
import UserNotifications

struct Player: Decodable, Identifiable {
    var player: String
    var title: String
    var artist: String
    var playing: Bool
    var next: Bool
    var previous: Bool
    var id: String { player }
}

struct Sound: Decodable {
    var name: String
    var percent: Int
    var muted: Bool
    var max: Int
}

struct Battery: Decodable {
    var charge: Int
    var charging: Bool
}

struct Computer: Decodable, Identifiable {
    var id: String
    var name: String
    var paired: Bool
    var connected: [String]
    /// "asks" when the computer wants to pair, "waiting" when we asked.
    var pairing: String?
    var code: String?
    var note: String?
    var battery: Battery?
    var players: [Player]?
    var sound: Sound?
    var clipboard: Bool?
    var media: Bool?
    var here: Bool { !connected.isEmpty }
}

private struct Event: Decodable {
    var event: String
    var devices: [Computer]?
    var id, name, code, title, text, from, path, link, type: String?
}

/// A code that was scanned and that the person has not said yes to yet.
struct Scan: Equatable {
    var link: String
    var name: String
    var busy = false
    var error: String?
}

private func take(_ s: UnsafeMutablePointer<CChar>?) -> String? {
    guard let s else { return nil }
    defer { toren_free(s) }
    return String(cString: s)
}

/// The one place that talks to the engine.
@MainActor
final class Link: ObservableObject {
    static let shared = Link()

    @Published private(set) var computers: [Computer] = []
    @Published private(set) var problem: String?
    @Published var scan: Scan?
    @Published var message: String?
    @Published private(set) var ringing = false

    private var known: Set<String> = []
    private var ringer: AVAudioPlayerNode?
    private let audio = AVAudioEngine()

    func start() {
        let files = FileManager.default
        let data = files.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appending(path: "link")
        // files that arrive show up in the Files app, under Toren Connect
        let inbox = files.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let answer = Self.call(["data": data.path, "downloads": inbox.path, "name": UIDevice.current.name], toren_start)
        if let e = answer["error"] as? String {
            problem = e
            return
        }
        UIDevice.current.isBatteryMonitoringEnabled = true
        for name in [UIDevice.batteryLevelDidChangeNotification, UIDevice.batteryStateDidChangeNotification] {
            NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                Task { @MainActor in Link.shared.battery() }
            }
        }
        Thread.detachNewThread {
            while true {
                guard let text = take(toren_next()), let e = try? JSONDecoder().decode(Event.self, from: Data(text.utf8)) else { continue }
                Task { @MainActor in Link.shared.happened(e) }
            }
        }
        look()
    }

    private nonisolated static func call(_ q: [String: Any], _ f: (UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?) -> [String: Any] {
        guard let d = try? JSONSerialization.data(withJSONObject: q), let r = take(f(String(decoding: d, as: UTF8.self))) else { return ["error": "the engine does not answer"] }
        return (try? JSONSerialization.jsonObject(with: Data(r.utf8)) as? [String: Any]) ?? [:]
    }

    /// Ask in the background; `done` hears the problem, or nil.
    func ask(_ what: String, _ fields: [String: Any] = [:], done: (@MainActor (String?) -> Void)? = nil) {
        var q = fields
        q["do"] = what
        DispatchQueue.global(qos: .userInitiated).async {
            let error = Self.call(q, toren_ask)["error"] as? String
            Task { @MainActor in
                if let done { done(error) } else if let error { self.message = error }
            }
        }
    }

    func send(_ c: Computer, _ type: String, _ body: [String: Any]) {
        ask("send", ["id": c.id, "type": type, "body": body]) { _ in }
    }

    func look() {
        ask("look") { _ in }
    }

    private func happened(_ e: Event) {
        switch e.event {
        case "devices":
            computers = (e.devices ?? []).sorted { ($0.paired ? 0 : 1, $0.name) < ($1.paired ? 0 : 1, $1.name) }
            let here = Set(computers.filter { $0.paired && $0.here }.map(\.id))
            let new = here.subtracting(known)
            known = here
            if !new.isEmpty { battery() }
        case "say": message = [e.title, e.text].compactMap { $0 }.joined(separator: "\n")
        case "file":
            let name = e.path.map { URL(filePath: $0).lastPathComponent } ?? "A file"
            message = "\(name) from \(e.from ?? "the computer") is in the Files app, under Toren Connect."
        case "copy": UIPasteboard.general.string = e.text
        case "open": if let l = e.link.flatMap(URL.init(string:)), ["http", "https"].contains(l.scheme?.lowercased()) { UIApplication.shared.open(l) }
        case "message" where e.type == "kdeconnect.findmyphone.request": ringing ? stopRinging() : ring()
        default: break
        }
    }

    private func battery() {
        let d = UIDevice.current
        guard d.batteryLevel >= 0 else { return }
        let body: [String: Any] = ["currentCharge": Int((d.batteryLevel * 100).rounded()), "isCharging": d.batteryState != .unplugged, "thresholdEvent": 0]
        for c in computers where c.paired && c.here { send(c, "kdeconnect.battery", body) }
    }

    // MARK: The scanned code

    func opened(_ url: URL) {
        guard url.scheme == "torenconnect" else { return }
        let r = Self.call(["do": "read", "link": url.absoluteString], toren_ask)
        if let name = r["name"] as? String { scan = Scan(link: url.absoluteString, name: name) } else { message = "This code is not complete. Scan it again." }
    }

    func connect() {
        guard var s = scan, !s.busy else { return }
        s.busy = true
        s.error = nil
        scan = s
        ask("scan", ["link": s.link]) { error in
            guard self.scan?.link == s.link else { return }
            if let error {
                self.scan?.busy = false
                self.scan?.error = error
            } else {
                self.scan = nil
            }
        }
    }

    // MARK: Files

    func send(_ urls: [URL], to c: Computer) {
        message = "Sending to \(c.name)…"
        DispatchQueue.global(qos: .userInitiated).async {
            var failed: String?
            for u in urls {
                let ours = u.startAccessingSecurityScopedResource()
                defer { if ours { u.stopAccessingSecurityScopedResource() } }
                let r = take(toren_send_file(c.id, u.path, u.lastPathComponent)) ?? ""
                let v = try? JSONSerialization.jsonObject(with: Data(r.utf8)) as? [String: Any]
                if let e = v?["error"] as? String { failed = "\(u.lastPathComponent): \(e)" }
            }
            Task { @MainActor in self.message = failed ?? "Sent to \(c.name)." }
        }
    }

    // MARK: Ringing

    /// A made sound, so no recording has to be shipped. Rings in silent mode too.
    private func ring() {
        let rate = 44100.0
        guard let format = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1), let b = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(rate)), let out = b.floatChannelData?[0] else { return }
        b.frameLength = b.frameCapacity
        for i in 0..<Int(b.frameLength) {
            let t = Double(i) / rate
            let on = t.truncatingRemainder(dividingBy: 0.25) < 0.15 && t < 0.75
            out[i] = on ? Float(sin(2 * .pi * 1760 * t) * 0.8) : 0
        }
        do {
            try AVAudioSession.sharedInstance().setCategory(.playback)
            try AVAudioSession.sharedInstance().setActive(true)
            let node = AVAudioPlayerNode()
            audio.attach(node)
            audio.connect(node, to: audio.mainMixerNode, format: format)
            try audio.start()
            node.scheduleBuffer(b, at: nil, options: .loops)
            node.play()
            ringer = node
            ringing = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 60) { if self.ringer === node { self.stopRinging() } }
        } catch {
            message = "Your computer is looking for this phone."
        }
    }

    func stopRinging() {
        if let ringer {
            ringer.stop()
            audio.stop()
            audio.detach(ringer)
        }
        ringer = nil
        ringing = false
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}
