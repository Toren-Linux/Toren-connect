import SwiftUI
import UniformTypeIdentifiers

@main
struct TorenConnect: App {
    @StateObject private var link = Link.shared
    @Environment(\.scenePhase) private var phase

    init() {
        Link.shared.start()
    }

    var body: some Scene {
        WindowGroup {
            Home()
                .environmentObject(link)
                .tint(.accent)
                .onOpenURL { link.opened($0) }
                .onChange(of: phase) { if phase == .active { link.look() } }
        }
    }
}

extension Color {
    static let accent = Color(red: 0.55, green: 0.49, blue: 0.96)
}

struct Home: View {
    @EnvironmentObject var link: Link

    var body: some View {
        let paired = link.computers.filter(\.paired)
        let near = link.computers.filter { !$0.paired }
        NavigationStack {
            List {
                if let p = link.problem { Section { Text("The connection could not start: \(p)").foregroundStyle(.red) } }
                ForEach(near.filter { $0.pairing == "asks" }) { Asks(c: $0) }
                if paired.isEmpty { Welcome() }
                ForEach(paired) { One(c: $0) }
                let others = near.filter { $0.pairing != "asks" }
                if !others.isEmpty { Section("Nearby") { ForEach(others) { Near(c: $0) } } }
            }
            .navigationTitle("Toren Connect")
            .refreshable { link.look() }
        }
        .sheet(isPresented: Binding(get: { link.scan != nil }, set: { if !$0 { link.scan = nil } })) { ScanSheet().presentationDetents([.medium]) }
        .alert(link.message ?? "", isPresented: Binding(get: { link.message != nil }, set: { if !$0 { link.message = nil } })) { Button("OK") {} }
        .fullScreenCover(isPresented: Binding(get: { link.ringing }, set: { if !$0 { link.stopRinging() } })) {
            Button { link.stopRinging() } label: {
                VStack(spacing: 20) {
                    Image(systemName: "bell.and.waves.left.and.right.fill").font(.system(size: 80))
                    Text("Your computer is looking for this phone").font(.title2)
                    Text("Tap to stop")
                }.frame(maxWidth: .infinity, maxHeight: .infinity).multilineTextAlignment(.center)
            }
        }
    }
}

struct Welcome: View {
    var body: some View {
        Section("Connect your computer") {
            Label("On the computer, open Settings and then Phone.", systemImage: "1.circle.fill")
            Label("Turn on “Connect to phones”, then click “Show code”.", systemImage: "2.circle.fill")
            Label("Point the camera at the code and open the link.", systemImage: "3.circle.fill")
        }
    }
}

struct Asks: View {
    @EnvironmentObject var link: Link
    let c: Computer

    var body: some View {
        Section {
            Text("\(c.name) wants to pair").font(.headline)
            Text("Pair only if the computer shows the same code.")
            Text(c.code ?? "").font(.title.monospaced())
            Button("Pair") { answer(true) }
            Button("No", role: .cancel) { answer(false) }
        }
    }

    private func answer(_ yes: Bool) { link.ask("answer", ["id": c.id, "code": c.code ?? "", "yes": yes]) }
}

struct Near: View {
    @EnvironmentObject var link: Link
    let c: Computer

    var body: some View {
        HStack {
            VStack(alignment: .leading) {
                Text(c.name)
                if c.pairing == "waiting" {
                    Text("Say yes on the computer if it shows \(c.code ?? "")").font(.caption).foregroundStyle(.secondary)
                } else if let n = c.note {
                    Text(n).font(.caption).foregroundStyle(.secondary)
                }
            }
            Spacer()
            if c.pairing == "waiting" { ProgressView() } else { Button("Pair") { link.ask("pair", ["id": c.id]) } }
        }
    }
}

struct One: View {
    @EnvironmentObject var link: Link
    let c: Computer
    @State private var picking = false
    @State private var forget = false
    @State private var volume: Double?

    private var status: String {
        guard c.here else { return "Not connected" }
        let battery = c.battery.map { " · \($0.charge)%" + ($0.charging ? ", charging" : "") } ?? ""
        return "Connected over Wi-Fi" + battery
    }

    var body: some View {
        Section {
            HStack(spacing: 14) {
                Image(systemName: "laptopcomputer").font(.largeTitle).foregroundStyle(c.here ? Color.accent : .secondary)
                VStack(alignment: .leading) {
                    Text(c.name).font(.title2.bold()).lineLimit(1)
                    Text(status).font(.subheadline).foregroundStyle(.secondary)
                }
            }
            if c.here {
                Button { picking = true } label: { Label("Send files", systemImage: "square.and.arrow.up") }
                    .fileImporter(isPresented: $picking, allowedContentTypes: [.item], allowsMultipleSelection: true) { r in
                        if case .success(let urls) = r, !urls.isEmpty { link.send(urls, to: c) }
                    }
                // the system's own button may read the clipboard without a question
                HStack {
                    Label("Send clipboard", systemImage: "doc.on.clipboard")
                    Spacer()
                    PasteButton(payloadType: String.self) { t in
                        guard let t = t.first else { return }
                        Task { @MainActor in link.ask("share", ["id": c.id, "text": t]) { link.message = $0 ?? "Copied to \(c.name)." } }
                    }.labelStyle(.titleOnly)
                }
                NavigationLink { Slides(c: c) } label: { Label("Slideshow", systemImage: "play.rectangle") }
            }
        }
        if c.here, c.media == true, c.sound != nil || c.players?.isEmpty == false {
            Section("Music and volume") {
                ForEach((c.players ?? []).sorted { $0.playing && !$1.playing }.prefix(3)) { Playing(c: c, p: $0) }
                if let s = c.sound {
                    HStack {
                        Button { link.send(c, "kdeconnect.systemvolume.request", ["name": s.name, "muted": !s.muted]) } label: { Image(systemName: s.muted ? "speaker.slash.fill" : "speaker.wave.2.fill") }
                            .buttonStyle(.borderless).accessibilityLabel(s.muted ? "Sound on" : "Sound off")
                        Slider(value: Binding(get: { volume ?? Double(min(s.percent, 100)) }, set: { v in
                            if Int(v) != Int(volume ?? -1) { link.send(c, "kdeconnect.systemvolume.request", ["name": s.name, "volume": s.max * Int(v) / 100]) }
                            volume = v
                        }), in: 0...100) { editing in if !editing { volume = nil } }
                    }
                }
            }
        }
        Section {
            Toggle("Shared clipboard", isOn: allow("clipboard", c.clipboard))
            Toggle("Music and volume", isOn: allow("media", c.media))
            Button("Forget this computer", role: .destructive) { forget = true }
                .confirmationDialog("Forget \(c.name)? To connect again you have to scan a new code.", isPresented: $forget, titleVisibility: .visible) {
                    Button("Forget", role: .destructive) { link.ask("unpair", ["id": c.id]) }
                }
        } footer: {
            Text("iPhones only stay connected while this app is open. Apple does not let apps read notifications or calls.")
        }
    }

    private func allow(_ what: String, _ on: Bool?) -> Binding<Bool> {
        Binding(get: { on == true }, set: { link.ask("allow", ["id": c.id, "what": what, "on": $0]) })
    }
}

struct Playing: View {
    @EnvironmentObject var link: Link
    let c: Computer
    let p: Player

    var body: some View {
        HStack(spacing: 18) {
            VStack(alignment: .leading) {
                Text(p.title.isEmpty ? p.player : p.title).lineLimit(1)
                Text(p.artist.isEmpty ? p.player : p.artist).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer()
            Button { press("Previous") } label: { Image(systemName: "backward.fill") }.disabled(!p.previous).accessibilityLabel("Previous")
            Button { press("PlayPause") } label: { Image(systemName: p.playing ? "pause.fill" : "play.fill").font(.title2) }.accessibilityLabel(p.playing ? "Pause" : "Play")
            Button { press("Next") } label: { Image(systemName: "forward.fill") }.disabled(!p.next).accessibilityLabel("Next")
        }.buttonStyle(.borderless)
    }

    private func press(_ what: String) { link.send(c, "kdeconnect.mpris.request", ["player": p.player, "action": what]) }
}

struct Slides: View {
    @EnvironmentObject var link: Link
    let c: Computer

    var body: some View {
        VStack(spacing: 14) {
            page("Next", "chevron.right", 9).frame(maxHeight: .infinity)
            page("Previous", "chevron.left", 8).frame(height: 150)
            Text("Nothing happens? Turn on “Slideshow remote” for this phone in the computer's Settings, under Phone.").font(.caption).foregroundStyle(.secondary)
        }
        .padding()
        .navigationTitle("Slideshow")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { UIApplication.shared.isIdleTimerDisabled = true }
        .onDisappear { UIApplication.shared.isIdleTimerDisabled = false }
    }

    private func page(_ title: String, _ icon: String, _ key: Int) -> some View {
        Button { link.send(c, "kdeconnect.mousepad.request", ["specialKey": key]) } label: {
            VStack(spacing: 10) {
                Image(systemName: icon).font(.system(size: 60))
                Text(title).font(.title2)
            }.frame(maxWidth: .infinity, maxHeight: .infinity).background(Color.accent.opacity(key == 9 ? 0.25 : 0.12), in: RoundedRectangle(cornerRadius: 28))
        }
    }
}

struct ScanSheet: View {
    @EnvironmentObject var link: Link

    var body: some View {
        if let s = link.scan {
            VStack(spacing: 18) {
                Image(systemName: "laptopcomputer").font(.system(size: 56)).foregroundStyle(Color.accent)
                Text("Connect to \(s.name)?").font(.title2.bold())
                if s.busy {
                    ProgressView("Connecting…")
                } else {
                    Text(s.error.map { "It did not work: \($0). Check that both are on the same Wi-Fi and that the code is still on the screen." } ?? "Only connect to a computer you know. It can send you files.")
                        .multilineTextAlignment(.center).foregroundStyle(.secondary)
                    Button(s.error == nil ? "Connect" : "Try again") { link.connect() }.buttonStyle(.borderedProminent).controlSize(.large)
                }
                Button("Cancel") { link.scan = nil }
            }.padding(28)
        }
    }
}
