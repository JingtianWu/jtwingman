import AppKit
import WebKit

final class AppDelegate: NSObject, NSApplicationDelegate, WKScriptMessageHandler {
    private let backend: Backend
    /// JT.app's background agent, which runs the backend; nil in development.
    private let backgroundAgent: HudBackgroundAgent?
    /// The page loaded while macOS waited for the user to allow the background agent; it reloads
    /// once the agent runs.
    private var attachWaitsForAgent = false
    /// The desktop driver's daemon, when JT carries the driver.
    var driver: CuaDriverHost?
    /// The desktop helper, when JT has one.
    var desktopHelper: DesktopHelperHost?
    private var computerUseGrants = ComputerUseGrants()
    private let page: URL
    let voiceSettings = VoiceSettings()
    private let microphones = MicrophoneCatalog()
    lazy var voice = Voice(inputMode: voiceSettings.inputMode) { [voiceSettings] in
        voiceSettings.listeningMicrophoneUID(builtIn: AudioInputDeviceObserver.builtInMicrophoneUID())
    }
    private let shortcuts = VoiceShortcutMonitor()
    private var keyboardAccessDenied = false
    private var keyboardAccessTask: Task<Void, Never>?
    lazy var talkTurns = PushToTalkTurns(host: self)
    private var duckingState = VoiceDuckingState()
    private lazy var ducking = OtherAudioDucking()
    private let outputRoutes = MacRealtimeTalkOutputRouteObserver()
    private let networkMonitor = RealtimeNetworkPathMonitor()
    private var networkTask: Task<Void, Never>?
    private let connection = RealtimeConnection()
    /// Replies the shell waits for, by request id: the error, or the result.
    private var pendingReplies: [String: (Error?, [String: Any]?) -> Void] = [:]
    private var voiceSessionId: String?
    private var realtimeThreadId: String?
    private var pageIsReady = false
    private var hud: HudController?
    /// What JT draws while it explains, in time with its voice.
    private let sketch = SketchOverlay()
    /// What JT says, as text while it is said.
    private(set) lazy var captions = CaptionOverlay(isOn: voiceSettings.captions)
    /// The conversation the sketch was drawn in.
    private var sketchThreadId: String?
    private var states = HudStateTracker()
    private var nextRequest = 0
    /// The thread with the voice session, where the microphone's frames go.
    private(set) var liveThreadId: String?
    /// The thread whose voice session was lost while JT reconnects to it: always listening keeps
    /// sending there, and the backend keeps what the user says until JT is back.
    private var lostThreadId: String?
    /// The thread voice is on for, from its start until it is stopped, across reconnects.
    var voiceThreadId: String? { connection.voiceThread }

    private let attachmentsRoot: URL
    private let pageRoot: URL?
    private lazy var statusItem = HudStatusItem(
        show: { [weak self] in self?.hud?.openWherePointerIs() },
        allowInLoginItems: { [weak self] in self?.backgroundAgent?.allowInLoginItems() })

    init(backend: Backend, backgroundAgent: HudBackgroundAgent?, page: URL, pageRoot: URL?, attachmentsRoot: URL) {
        self.backend = backend
        self.backgroundAgent = backgroundAgent
        self.page = page
        self.pageRoot = pageRoot
        self.attachmentsRoot = attachmentsRoot
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Copy, paste and select all reach the page through the Edit menu, even from a
        // non-activating panel; the HUD has no menu bar, so the menu is never shown.
        NSApp.mainMenu = editOnlyMenu()
        hud = HudController(page: page, pageRoot: pageRoot, attachmentsRoot: attachmentsRoot, messageHandler: self)
        statusItem.start()
        startBackgroundAgent()
        connection.host = self
        voice.playback.onResult = { [weak self] items in self?.sendPlayback(items) }
        voice.playback.onPlaying = { [weak self] item in self?.sendPlayback([item]) }
        voice.playback.onProgress = { [weak self] progress in
            self?.sketch.played(progress)
            self?.captions.played(progress)
        }
        voice.playback.onStopped = { [weak self] in
            self?.sketch.stop()
            self?.captions.stop()
        }
        captions.occupied = { [weak self] screen, answer in
            guard let self, let hud = self.hud else { return answer([]) }
            let board = self.sketch.boardFrame
            hud.occupied(on: screen) { answer($0 + (board.map { [$0] } ?? [])) }
        }
        voice.playback.drawingSounds?.isOn = voiceSettings.drawingSounds
        sketch.sounds = voice.playback.drawingSounds
        sketch.freeArea = { [weak self] screen in self?.hud?.freeArea(on: screen) ?? screen.visibleFrame }
        // JT answers a click by stopping the drawing it is telling; it does not leave another answer.
        sketch.canAsk = { [weak self] in
            guard let self, self.pageIsReady, let thread = self.sketchThreadId, thread == self.realtimeThreadId else { return false }
            return self.sketch.isTelling || !self.states.isBusy
        }
        sketch.onAsk = { [weak self] name, title in
            guard let self, let threadId = self.sketchThreadId, let text = SketchTarget.question(about: name, in: title) else { return }
            self.sendToPage("window.hudDrawing?.ask", ["threadId": threadId, "text": text])
        }
        voice.onPlaybackActivity = { [weak self] active in
            self?.observe(.playback(active: active))
            self?.updateDucking(.playback(active: active))
        }
        voice.onVoiceProcessingLowersOtherAudio = { [weak self] in self?.ducking.reapply() }
        // JT speaking while other audio is at full level waits for it to be lowered.
        voice.playback.leadIn = { [weak self] in
            guard let self, self.ducking.canLower, !self.duckingState.lowered else { return 0 }
            return TimeInterval(OtherAudioDucking.lowerRampSeconds)
        }
        voice.onProblem = { [weak self] problem in
            self?.observe(.microphone(hears: !(problem?.stopsHearing ?? false)))
            self?.sendVoiceSnapshot()
        }
        microphones.start { [weak self] in self?.sendVoiceSnapshot() }
        startShortcuts()
        connectWakeWord()
        // A click on one of JT.app's notifications opens the HUD on its item; a click on one
        // JT no longer knows opens the inbox.
        HudNotifications.shared.connect(openHud: { [weak self] in self?.hud?.openWherePointerIs() }, page: self)
        HudNotifications.shared.start()
        // Push to talk keeps its microphone running while JT is open, so a press never
        // waits for it to start.
        if voice.inputMode == .pushToTalk { startMicrophone() }
        // Other audio left lowered by an earlier run comes back now.
        _ = ducking
        outputRoutes.start { [weak self] _ in
            Task { @MainActor [weak self] in self?.ducking.outputDeviceChanged() }
        }
        networkTask = Task { @MainActor [weak self, networkMonitor] in
            for await status in networkMonitor.statusUpdates() {
                guard !Task.isCancelled, let self else { return }
                self.connection.networkChanged(status)
            }
        }
    }

    private func editOnlyMenu() -> NSMenu {
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        let redo = edit.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "z")
        redo.keyEquivalentModifierMask = [.command, .shift]
        edit.addItem(.separator())
        edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        let main = NSMenu()
        let item = NSMenuItem()
        item.submenu = edit
        main.addItem(item)
        return main
    }

    func observe(_ event: HudEvent) {
        if let state = states.apply(event) {
            hud?.setState(state)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        statusItem.stop()
        backgroundAgent?.stop()
        keyboardAccessTask?.cancel()
        shortcuts.stop()
        outputRoutes.stop()
        ducking.restore()
        networkTask?.cancel()
        networkTask = nil
        microphones.stop()
        voice.stop()
        backend.stop()
        driver?.stop()
        desktopHelper?.stop()
        HudNotifications.shared.stop()
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        switch message.name {
        case "hudReady":
            hud?.pageReady()
            pageIsReady = true
            // Every page load is a new connection to the running backend. Closing the old one
            // ends its voice session there, so the shell's voice state starts over too.
            liveThreadId = nil
            voiceSessionId = nil
            connection.reset()
            failPendingReplies()
            stopVoiceSession()
            sendVoiceSnapshot()
            attachBackend()
        case "backend":
            if let line = message.body as? String {
                let request = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]
                switch hud?.pageGate.verdict(on: request, from: message.frameInfo) {
                case .pass: break
                case let .refused(reply): return deliver(reply)
                case .ignored, nil: return
                }
                if let request { backgroundAgent?.pageSent(request) }
                if let request, PageGate.answersOrDirectsJT(request) { talkTurns.clicked() }
                if let request,
                   let method = request["method"] as? String,
                   let params = request["params"] as? [String: Any]
                {
                    if method == "thread/voice/appendText", params["requestResponse"] as? Bool == true {
                        // Before JT's voice stops for it, so an exchange that is on stays on.
                        updateDucking(.textRequestSent)
                        voice.stopPlayback()
                        observe(.textSent)
                    }
                }
                computerUseGrants.observePageRequest(line)
                backend.send(line)
                // Once the page's connection is initialized, the backend learns which app is JT and
                // where this JT.app's desktop driver and helper listen; it forgets them when the connection
                // closes.
                if request?["method"] as? String == "initialized" {
                    attachDesktopDriver()
                }
            }
        case "voice":
            if let body = message.body as? [String: Any] {
                handleVoiceSetting(body)
            }
        case "presentation":
            if let body = message.body as? [String: Any] {
                hud?.receive(body)
            }
        default:
            break
        }
    }

    /// Attaches the page's connection to the backend, unless macOS runs the backend only once
    /// the user allows JT in Login Items; the bars show failed until then.
    private func attachBackend() {
        guard backgroundAgent?.awaitsApproval != true else {
            attachWaitsForAgent = true
            observe(.sessionFailed)
            return
        }
        attachWaitsForAgent = false
        observe(.connecting)
        backend.attach(onLine: { [weak self] line in self?.deliver(line) }) { error in
            if let error { fail("could not attach to the backend: \(error.localizedDescription)") }
        }
    }

    /// Registers JT.app's background agent. While macOS waits for approval, the status item
    /// offers Login Items. Once the agent runs after waiting, or after a restart for another
    /// build, the page reloads: a page load starts a new connection, initialize included.
    private func startBackgroundAgent() {
        guard let backgroundAgent else { return }
        backgroundAgent.onChange = { [weak self] state in
            guard let self else { return }
            self.statusItem.offersLoginItems = state == .needsApproval
            switch state {
            case .needsApproval:
                self.observe(.sessionFailed)
            case .running:
                if self.attachWaitsForAgent {
                    self.attachWaitsForAgent = false
                    self.hud?.webView.reload()
                }
            case .unknown, .notRegistered:
                break
            }
        }
        backgroundAgent.onRestarted = { [weak self] in self?.hud?.webView.reload() }
        backgroundAgent.start()
    }

    private func deliver(_ line: String) {
        backgroundAgent?.backendSent(line)
        hud?.pageGate.heard(line)
        computerUseGrants.observe(line)
        if line.contains("\"thread/voice/") || line.contains("\"id\":\"shell-"),
            handleVoice(line)
        {
            return
        }
        guard let data = try? JSONSerialization.data(withJSONObject: [line]),
            let literal = String(data: data, encoding: .utf8)
        else { return }
        hud?.webView.evaluateJavaScript("window.hud.receive(\(literal)[0])", completionHandler: nil)
    }
}

extension AppDelegate {
    /// Audio never passes through the web page. Returns true when the line was audio-only.
    private func handleVoice(_ line: String) -> Bool {
        guard let message = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]
        else { return false }
        if let id = message["id"] as? String, id.hasPrefix("shell-") {
            let error = (message["error"] as? [String: Any]).map {
                RealtimeRequestError(message: $0["message"] as? String ?? "The request was rejected")
            }
            if let reply = pendingReplies.removeValue(forKey: id) {
                reply(error, error == nil ? message["result"] as? [String: Any] : nil)
            } else if let error {
                log("audio was rejected: \(error.message)")
            }
            return true
        }
        let params = message["params"] as? [String: Any]
        let method = message["method"] as? String
        guard method == "thread/voice/event", let event = params?["type"] as? String else { return false }
        if voiceSessionId == nil || params?["voiceSessionId"] as? String != voiceSessionId { return true }
        // Only the current attempt's events reach the page; a session being closed is the shell's alone.
        let toPage = connection.owns(
            sessionId: params?["voiceSessionId"] as? String, threadId: params?["threadId"] as? String)
        captions.receive(event, params)
        switch event {
        case "ready":
            observe(.sessionStarted)
            if let threadId = params?["threadId"] as? String {
                liveThreadId = threadId
                lostThreadId = nil
                // The capture keeps running across a move; only its target changes. A new
                // session also tries a denied or failed microphone again.
                if !voice.isCapturing {
                    startMicrophone()
                } else {
                    voice.retry()
                }
            }
        case "close":
            voiceSessionId = nil
            if params?["reason"] as? String == "requested" {
                liveThreadId = nil
                // Our own close is a move to another conversation: the reply stops, the capture stays.
                voice.stopPlayback()
                talkTurns.reset()
                observe(.connecting)
            } else {
                connectionLost(reconnects: true)
                observe(.sessionFailed)
            }
        case "error":
            voiceSessionId = nil
            let kind = (params?["kind"] as? String).flatMap(RealtimeErrorKind.init(rawValue:)) ?? .transient
            connectionLost(reconnects: kind == .transient || kind == .playback)
            // An idle end is the provider resting the session, not a failure.
            observe(kind == .idle ? .sessionRested : .sessionFailed)
        case "transcript":
            if params?["role"] as? String == "assistant", params?["final"] as? Bool == false {
                observe(.replyStarted)
            }
        case "audio":
            if let audio = params?["audio"] as? [String: Any],
               let encoded = audio["data"] as? String,
               let pcm16 = Data(base64Encoded: encoded),
               let positionData = audio["position"],
               let data = try? JSONSerialization.data(withJSONObject: positionData),
               let position = try? JSONDecoder().decode(RealtimeAudioPosition.self, from: data)
            {
                voice.playback.append(pcm16, at: position)
                captions.audio(pcm16, at: position)
            }
            return true
        // The reply after this speaks one sentence of a sketch; the sentence's audio draws it.
        case "sketchBeat":
            if let raw = params?["beat"], let data = try? JSONSerialization.data(withJSONObject: raw) {
                do {
                    sketch.add(try JSONDecoder().decode(SketchBeat.self, from: data))
                    sketchThreadId = params?["threadId"] as? String
                } catch {
                    log("a drawing could not be read: \(error)")
                }
            }
            return true
        // In push to talk the keys, not the voice detector, start and end a turn.
        case "speechStarted":
            if voice.inputMode != .pushToTalk {
                voice.stopPlayback()
                observe(.speechStarted)
                updateDucking(.speechStarted)
            }
        case "speechStopped":
            if voice.inputMode != .pushToTalk {
                observe(.speechStopped)
                updateDucking(.speechStopped)
            }
        case "turnEnded":
            talkTurns.turnEnded(replyRequested: params?["replyRequested"] as? Bool == true)
        case "replyDone":
            talkTurns.responseDone(toolCall: params?["awaitsToolResult"] as? Bool == true)
        case "replyCancelled":
            if let id = params?["replyId"] as? String {
                voice.playback.responseCancelled(id)
                talkTurns.responseCancelled()
            }
        case "audioStarted", "audioDone":
            if let raw = params?["position"],
               let data = try? JSONSerialization.data(withJSONObject: raw),
               let position = try? JSONDecoder().decode(RealtimeAudioPosition.self, from: data)
            {
                if event == "audioStarted" {
                    voice.playback.started(position)
                    captions.audioStarted(position)
                } else {
                    voice.playback.audioDone(position)
                }
            }
        default:
            break
        }
        // After the audio side has handled it, so recovery's state is the last word.
        connection.apply(event: event, params: params)
        return !toPage
    }

    /// The page's voice settings and problem actions.
    private func handleVoiceSetting(_ body: [String: Any]) {
        switch body["type"] as? String {
        case "set-microphone":
            guard voiceSettings.selectMicrophone(body["id"] as? String, from: microphones.devices) else {
                log("microphone choice ignored: not an available microphone")
                sendVoiceSnapshot()
                return
            }
            voice.inputSelectionDidChange()
            sendVoiceSnapshot()
        case "voice-on":
            guard let threadId = body["threadId"] as? String else { return }
            connection.turnOn(threadId)
        case "voice-retry":
            if connection.dormant { wakeVoice() } else { connection.retry() }
        case "voice-leave":
            connection.leave()
        case "voice-off":
            connection.leave()
            voiceSessionId = nil
            liveThreadId = nil
            lostThreadId = nil
            stopVoiceSession()
        case "retry-microphone":
            voice.retry()
        case "open-microphone-settings":
            SystemSettingsURLSupport.openPrivacySettings(for: .microphone)
        case "set-input-mode":
            guard let mode = (body["mode"] as? String).flatMap(VoiceInputMode.init(rawValue:)) else {
                log("input mode ignored: not a known mode")
                sendVoiceSnapshot()
                return
            }
            guard mode != voiceSettings.inputMode else { return }
            voiceSettings.inputMode = mode
            talkTurns.setInputMode(mode)
            sendVoiceSnapshot()
        case "set-captions":
            guard let on = body["on"] as? Bool else {
                log("captions setting ignored: not on or off")
                sendVoiceSnapshot()
                return
            }
            voiceSettings.captions = on
            captions.isOn = on
            sendVoiceSnapshot()
        case "set-drawing-sounds":
            guard let on = body["on"] as? Bool else {
                log("drawing sounds setting ignored: not on or off")
                sendVoiceSnapshot()
                return
            }
            voiceSettings.drawingSounds = on
            voice.playback.drawingSounds?.isOn = on
            sendVoiceSnapshot()
        case "open-keyboard-settings":
            SystemSettingsURLSupport.openPrivacySettings(for: .inputMonitoring)
            watchForKeyboardAccess()
        default:
            handleWakeWordSetting(body)
        }
    }

    func sendVoiceSnapshot() {
        guard pageIsReady else { return }
        let snapshot = VoiceSnapshot(
            settings: voiceSettings, devices: microphones.devices, problem: voice.problem,
            keyboardAccessDenied: keyboardAccessDenied,
            builtInMicrophoneID: AudioInputDeviceObserver.builtInMicrophoneUID())
        guard let data = try? JSONEncoder().encode(snapshot), let json = String(data: data, encoding: .utf8)
        else { return }
        hud?.webView.evaluateJavaScript("window.hudVoice?.receive(\(json))") { _, error in
            if let error { log("voice update failed: \(error.localizedDescription)") }
        }
    }

    private func sendPlayback(_ items: [RealtimePlaybackItem]) {
        guard let threadId = realtimeThreadId, let sessionId = voiceSessionId,
              let data = try? JSONEncoder().encode(items),
              let encoded = try? JSONSerialization.jsonObject(with: data) else { return }
        sendShellRequest(
            "thread/voice/playback",
            ["threadId": threadId, "report": ["voiceSessionId": sessionId, "items": encoded]])
    }

    private func sendAudio(_ chunk: Data) {
        // While JT reconnects, always listening's frames go to the conversation it lost, which
        // keeps them. Between a move's close and open there is nowhere to send; the frames are
        // dropped.
        guard let threadId = liveThreadId ?? lostThreadId else { return }
        sendShellRequest(
            "thread/voice/appendAudio",
            [
                "threadId": threadId,
                "audio": [
                    "data": chunk.base64EncodedString(),
                    "sampleRate": Int(Voice.sampleRate),
                    "numChannels": 1,
                    "samplesPerChannel": chunk.count / MemoryLayout<Int16>.size,
                    "itemId": NSNull(),
                ],
            ])
    }

    /// A request of the shell's own; its reply is consumed by `handleVoice` and passed to `reply`.
    private func sendShellRequest(
        _ method: String, _ params: [String: Any], reply: ((Error?) -> Void)? = nil
    ) {
        sendShellRequest(method, params, answer: reply.map { reply in { error, _ in reply(error) } })
    }

    /// A request of the shell's own whose answer carries the backend's result.
    private func sendShellRequest(
        _ method: String, _ params: [String: Any], answer reply: ((Error?, [String: Any]?) -> Void)?
    ) {
        nextRequest += 1
        let id = "shell-\(nextRequest)"
        let request: [String: Any] = ["id": id, "method": method, "params": params]
        guard let data = try? JSONSerialization.data(withJSONObject: request),
              let line = String(data: data, encoding: .utf8)
        else {
            reply?(RealtimeRequestError(message: "\(method) could not be encoded"), nil)
            return
        }
        if let reply { pendingReplies[id] = reply }
        backend.send(line)
    }

    /// Names this JT.app, and the desktop driver and helper it runs, to the backend over the page's
    /// connection; JT.app names itself whether or not they run.
    private func attachDesktopDriver() {
        let params = CuaDriverLaunch.attachParams(
            socket: driver?.socket,
            helperSocket: desktopHelper?.socket,
            hostBundleID: CuaDriverLaunch.hostBundleID,
            hostPID: ProcessInfo.processInfo.processIdentifier)
        sendShellRequest("desktop/driver/attach", params) { error in
            if let error {
                NSLog("JT: the backend did not take the desktop driver: %@", error.localizedDescription)
            }
        }
    }

    /// A new connection is answered nothing the old one asked.
    private func failPendingReplies() {
        let replies = pendingReplies
        pendingReplies = [:]
        for reply in replies.values { reply(RealtimeRequestError(message: "The connection to the backend was replaced"), nil) }
    }

    /// Watches the talk and stop keys in both modes; the talk keys only act in push to talk.
    private func startShortcuts() {
        do {
            try shortcuts.start { action in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    // The stop keys stop JT; with nothing left to stop, they close its drawing.
                    if action == .interrupt, !self.voice.playback.active { self.sketch.dismiss() }
                    self.talkTurns.handle(action)
                }
            }
            if keyboardAccessDenied {
                keyboardAccessDenied = false
                sendVoiceSnapshot()
            }
        } catch VoiceShortcutMonitorError.listenPermissionDenied {
            log("talk keys unavailable: Input Monitoring is not allowed")
            keyboardAccessDenied = true
            sendVoiceSnapshot()
        } catch {
            log("talk keys unavailable: \(error.localizedDescription)")
        }
    }

    /// After Open Settings, checks each second for a minute whether Input Monitoring was
    /// allowed, and starts the keys once it is.
    private func watchForKeyboardAccess() {
        keyboardAccessTask?.cancel()
        keyboardAccessTask = Task { @MainActor [weak self] in
            for _ in 0..<60 {
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                guard !Task.isCancelled, let self else { return }
                if CGPreflightListenEventAccess() {
                    self.startShortcuts()
                    return
                }
            }
        }
    }

    private func startMicrophone() {
        voice.start { [weak self] frame in self?.sendAudio(frame.data) }
    }

    /// The connection was lost. Always listening keeps listening while JT reconnects; when JT
    /// does not reconnect (a permanent error, or voice resting) it stops. The reply stops either way.
    private func connectionLost(reconnects: Bool) {
        let lost = liveThreadId ?? lostThreadId
        liveThreadId = nil
        if voice.inputMode == .alwaysListening, reconnects, let lost, lost == voiceThreadId {
            lostThreadId = lost
            voice.stopPlayback()
            talkTurns.reset()
        } else {
            stopVoiceSession()
        }
    }

    /// The voice session is over. Push to talk keeps its microphone running while JT is open.
    private func stopVoiceSession() {
        lostThreadId = nil
        if voice.inputMode == .pushToTalk {
            voice.stopPlayback()
        } else {
            voice.stop()
        }
        talkTurns.reset()
    }
}

extension AppDelegate: RealtimeConnectionHost {
    func sendRealtimeStart(threadId: String, sessionId: String, reply: @escaping (Error?) -> Void) {
        voice.playback.beginSession()
        captions.reset()
        realtimeThreadId = threadId
        voiceSessionId = sessionId
        liveThreadId = nil
        talkTurns.reset()
        sendShellRequest(
            "thread/voice/start",
            realtimeStartParams(threadId: threadId, sessionId: sessionId, inputMode: voiceSettings.inputMode),
            reply: reply)
        // With screen context on, a session's start asks for Screen Recording when it is missing.
        sendShellRequest("config/read", [:], answer: { [weak self] _, result in
            self?.computerUseGrants.voiceStarting(config: result?["config"] as? [String: Any])
        })
    }

    func sendRealtimeStop(threadId: String, reply: @escaping (Error?) -> Void) {
        voice.stopPlayback()
        liveThreadId = nil
        lostThreadId = nil
        sendShellRequest("thread/voice/stop", ["threadId": threadId], reply: reply)
    }

    func connectionChanged(threadId: String, state: RealtimeConnectionState) {
        switch state {
        case .failed, .waitingForNetwork, .dormant:
            // JT stopped trying to reconnect, waits for the network, or rests until asked for:
            // always listening's microphone rests until it tries again, and the backend keeps
            // what it heard.
            lostThreadId = nil
            if voice.inputMode == .alwaysListening, liveThreadId == nil { voice.stop() }
        case .connecting, .connected, .reconnecting:
            break
        }
        sendToPage("window.hudConnection?.receive", HudConnectionUpdate(threadId: threadId, state: state))
    }

    func voiceEnded(threadId: String) {
        sendToPage("window.hudConnection?.ended", threadId)
    }

    /// Calls a page function with the value, or with the array's elements as its arguments.
    private func sendToPage<Value: Encodable>(_ function: String, _ value: Value, spread: Bool = false) {
        guard pageIsReady, let data = try? JSONEncoder().encode(value),
              let json = String(data: data, encoding: .utf8)
        else { return }
        hud?.webView.evaluateJavaScript("\(function)(\(spread ? "..." : "")\(json))", completionHandler: nil)
    }
}

extension AppDelegate: HudNoticesPage {
    func open(_ id: String, _ conversationId: String?) {
        sendToPage("window.hudNotices?.open", [id, conversationId], spread: true)
    }

    func openInbox() {
        sendToPage("window.hudNotices?.openInbox", [String?](), spread: true)
    }
}

extension AppDelegate: PushToTalkHost {
    var activeInputMode: VoiceInputMode { voice.inputMode }

    var voiceRests: Bool { connection.dormant }

    /// A talk press, the wake word or a typed message while voice rests: the bars show it
    /// connecting until it is ready.
    func wakeVoice() {
        guard connection.dormant else { return }
        connection.retry()
        if !connection.dormant { observe(.connecting) }
    }

    func stopPlayback() {
        voice.stopPlayback()
    }

    func setForwarding(_ forwarding: Bool) {
        voice.setForwarding(forwarding)
    }

    func sendVoiceTurn(_ action: VoiceTurnAction, threadId: String) {
        sendShellRequest("thread/voice/voiceTurn", ["threadId": threadId, "action": action.rawValue])
    }

    func switchInputMode(to mode: VoiceInputMode) {
        // Always listening only captures during a voice session.
        if mode == .alwaysListening, liveThreadId == nil { voice.stop() }
        voice.setInputMode(mode)
        if mode == .pushToTalk, !voice.isCapturing { startMicrophone() }
        if let threadId = liveThreadId {
            sendShellRequest("thread/voice/inputMode", ["threadId": threadId, "inputMode": mode.rawValue])
        }
    }

    func updateDucking(_ event: VoiceDuckingState.Event) {
        duckingState.apply(event)
        ducking.set(lowered: duckingState.lowered)
    }
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("HUD: \(message)\n".utf8))
    exit(1)
}

HudLogFile.refuseInheritedSockets()

if CommandLine.arguments.dropFirst().first == MicrophoneCatalog.listFlag {
    MicrophoneCatalog.printMicrophones()
    exit(0)
}

if CommandLine.arguments.dropFirst().first == SketchDemo.flag {
    do {
        try MainActor.assumeIsolated { try SketchDemo.run(Array(CommandLine.arguments.dropFirst(2))) }
        exit(0)
    } catch {
        fail(error.localizedDescription)
    }
}

HudLogFile.captureDiscardedStandardError()

let environment = ProcessInfo.processInfo.environment
let launch: HudLaunch
switch HudLaunch.resolve(environment: environment, app: HudLaunch.appResources()) {
case let .success(resolved):
    launch = resolved
case .failure(.noBackend):
    fail("set JT_BACKEND to the path of codex-app-server")
case let .failure(.invalidPage(page)):
    fail("JT_PAGE is not a valid URL: \(page)")
}
guard FileManager.default.isExecutableFile(atPath: launch.backend.path) else {
    fail("the backend is not an executable file: \(launch.backend.path)")
}
let folders = BackendFolders.resolve(
    environment: environment, home: FileManager.default.homeDirectoryForCurrentUser)

// The desktop driver's daemon runs for as long as JT does; computer_use tasks reach it.
let driver = CuaDriverLaunch.socket(data: folders.data).flatMap { socket in
    CuaDriverHost.start(launch: CuaDriverLaunch.make(
        executable: CuaDriverLaunch.driver(environment: environment, backend: launch.backend),
        cursorThemes: CuaDriverLaunch.cursorThemes(app: HudLaunch.appResources()),
        socket: socket.path,
        hostBundleID: CuaDriverLaunch.hostBundleID,
        hostPID: ProcessInfo.processInfo.processIdentifier,
        inherited: environment))
}

// So does the desktop helper, which every conversation reaches.
let desktopHelper = DesktopHelperHost.start(
    executable: DesktopHelperHost.helper(environment: environment, backend: launch.backend),
    socket: DesktopHelperHost.socket(data: folders.data))

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let delegate = AppDelegate(
    // The backend learns the driver's and the helper's sockets over the attached connection, not at its start.
    backend: Backend(
        executable: launch.backend, folders: folders, mode: launch.backendMode,
        actsForUser: PageGate.pageIsJts(carried: launch.pageRoot != nil)),
    backgroundAgent: MainActor.assumeIsolated {
        HudBackgroundAgent.make(for: launch.backendMode, backend: launch.backend, data: folders.data)
    },
    page: launch.page,
    pageRoot: launch.pageRoot,
    attachmentsRoot: folders.data.appendingPathComponent("attachments", isDirectory: true))
delegate.driver = driver
delegate.desktopHelper = desktopHelper
app.delegate = delegate

signal(SIGINT, SIG_IGN)
let interrupt = DispatchSource.makeSignalSource(signal: SIGINT, queue: .main)
interrupt.setEventHandler { app.terminate(nil) }
interrupt.resume()

app.run()
