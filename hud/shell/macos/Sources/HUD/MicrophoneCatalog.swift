import AVFoundation
import Foundation

/// The microphones on this Mac, kept current as devices come and go.
///
/// While voice processing runs in a process, that process also sees its own aggregate devices
/// and the output devices' echo-reference inputs as microphones. The list is therefore read
/// by a short run of this program that never starts audio (`listFlag`).
@MainActor
final class MicrophoneCatalog {
    nonisolated static let listFlag = "--list-microphones"

    /// Capture devices only: Core Audio's own list also holds aggregate and output-side devices.
    nonisolated static func microphones() -> [AudioInputDeviceDescriptor] {
        let deviceTypes: [AVCaptureDevice.DeviceType]
        if #available(macOS 14.0, *) {
            deviceTypes = [.external, .microphone]
        } else {
            deviceTypes = [.externalUnknown, .builtInMicrophone]
        }
        let discovery = AVCaptureDevice.DiscoverySession(
            deviceTypes: deviceTypes,
            mediaType: .audio,
            position: .unspecified)
        let aliveUIDs = AudioInputDeviceObserver.aliveInputDeviceUIDs()
        let connectedDevices = discovery.devices.filter(\.isConnected)
        let devices = aliveUIDs.isEmpty
            ? connectedDevices
            : connectedDevices.filter { aliveUIDs.contains($0.uniqueID) }
        return devices.map { AudioInputDeviceDescriptor(uid: $0.uniqueID, name: $0.localizedName) }
    }

    /// Prints the microphones as JSON for `listFlag`.
    nonisolated static func printMicrophones() {
        let devices = self.microphones().map { VoiceSnapshot.Device(id: $0.uid, name: $0.name) }
        if let data = try? JSONEncoder().encode(devices) {
            FileHandle.standardOutput.write(data)
        }
    }

    private(set) var devices: [AudioInputDeviceDescriptor] = []

    private let observer = AudioInputDeviceObserver()
    private var onChange: @MainActor () -> Void = {}
    private var generation = 0
    private var refreshTask: Task<Void, Never>?

    func start(onChange: @escaping @MainActor () -> Void) {
        self.onChange = onChange
        self.refresh()
        self.observer.start { [weak self] in
            Task { @MainActor in self?.scheduleRefresh() }
        }
    }

    func stop() {
        self.observer.stop()
        self.refreshTask?.cancel()
        self.refreshTask = nil
        self.generation += 1
    }

    /// Device notifications come in bursts: the list is read once they settle.
    private func scheduleRefresh() {
        let previous = self.refreshTask
        previous?.cancel()
        self.refreshTask = Task { [weak self] in
            await previous?.value
            guard !Task.isCancelled else { return }
            try? await Task.sleep(nanoseconds: 300_000_000)
            guard !Task.isCancelled else { return }
            self?.refresh()
        }
    }

    /// Only the latest listing is kept; one that finishes after a newer request is dropped.
    private func refresh() {
        self.generation += 1
        let generation = self.generation
        Task.detached {
            let devices = Self.listFromCleanProcess()
            await MainActor.run { [weak self] in
                guard let self, self.generation == generation, let devices else { return }
                self.devices = devices
                self.onChange()
            }
        }
    }

    private nonisolated static func listFromCleanProcess() -> [AudioInputDeviceDescriptor]? {
        guard let executable = Bundle.main.executableURL else { return nil }
        let process = Process()
        process.executableURL = executable
        process.arguments = [self.listFlag]
        let output = Pipe()
        process.standardOutput = output
        do {
            try process.run()
        } catch {
            log("microphone list failed: \(error.localizedDescription)")
            return nil
        }
        let data = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        guard process.terminationStatus == 0,
              let devices = try? JSONDecoder().decode([VoiceSnapshot.Device].self, from: data)
        else {
            log("microphone list failed: status \(process.terminationStatus)")
            return nil
        }
        return devices.map { AudioInputDeviceDescriptor(uid: $0.id, name: $0.name) }
    }
}
