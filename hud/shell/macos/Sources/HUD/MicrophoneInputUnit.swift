import AudioToolbox
import CoreAudio
import Foundation

/// A microphone opened through Core Audio's device unit (AUHAL) with only its input side on. The
/// unit is tied to one device by ID, so the system's default microphone is neither used nor
/// changed, and no voice processing or output takes part.
final class MicrophoneInputUnit: MicrophoneInput {
    private static let inputBus: AudioUnitElement = 1
    private static let outputBus: AudioUnitElement = 0

    let layout: MicrophoneLayout
    private let deviceID: AudioDeviceID
    private let deviceChannels: Int
    private var unit: AudioUnit?
    private var tap: MicrophoneTap?
    private var watches: [(object: AudioObjectID, address: AudioObjectPropertyAddress, block: AudioObjectPropertyListenerBlock)] = []

    init(deviceID: AudioDeviceID) throws {
        guard Self.isAlive(deviceID) else { throw MicrophoneStreamError.deviceNotAvailable }
        var wanted = AudioComponentDescription(
            componentType: kAudioUnitType_Output,
            componentSubType: kAudioUnitSubType_HALOutput,
            componentManufacturer: kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0)
        var created: AudioUnit?
        guard let component = AudioComponentFindNext(nil, &wanted) else {
            throw MicrophoneStreamError.unitFailed(step: "finding the input unit", status: kAudioUnitErr_InvalidElement)
        }
        let status = AudioComponentInstanceNew(component, &created)
        guard status == noErr, let unit = created else {
            throw MicrophoneStreamError.unitFailed(step: "creating the input unit", status: status)
        }
        do {
            // The device can only be chosen once the input is on and the output off.
            try Self.set(unit, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, Self.inputBus, UInt32(1), "turning input on")
            try Self.set(unit, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, Self.outputBus, UInt32(0), "turning output off")
            try Self.set(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, deviceID, "choosing the microphone")
            var native = AudioStreamBasicDescription()
            var size = UInt32(MemoryLayout.size(ofValue: native))
            try Self.check(
                AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, Self.inputBus, &native, &size),
                "reading the microphone's format")
            let count = Int(native.mChannelsPerFrame)
            guard count > 0, native.mSampleRate.isFinite, native.mSampleRate > 0 else {
                throw MicrophoneStreamError.unsupportedFormat("\(count) channels, \(native.mSampleRate) Hz")
            }
            // The unit turns any sample type into Float32 but can't resample its input, so the
            // device's rate stays.
            let sampleSize = UInt32(MemoryLayout<Float>.size)
            let plain = AudioStreamBasicDescription(
                mSampleRate: native.mSampleRate,
                mFormatID: kAudioFormatLinearPCM,
                mFormatFlags: kAudioFormatFlagsNativeFloatPacked | kAudioFormatFlagIsNonInterleaved,
                mBytesPerPacket: sampleSize,
                mFramesPerPacket: 1,
                mBytesPerFrame: sampleSize,
                mChannelsPerFrame: native.mChannelsPerFrame,
                mBitsPerChannel: sampleSize * 8,
                mReserved: 0)
            let formatStatus = Self.status(
                setting: unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, Self.inputBus, plain)
            guard formatStatus == noErr else {
                throw MicrophoneStreamError.unsupportedFormat("\(count) channels, \(native.mSampleRate) Hz, status \(formatStatus)")
            }
            deviceChannels = count
            layout = MicrophoneLayout(
                sampleRate: native.mSampleRate,
                channels: MicrophoneLayout.channels(of: count, preferredPair: Self.preferredPair(deviceID)))
            self.deviceID = deviceID
            self.unit = unit
        } catch {
            AudioComponentInstanceDispose(unit)
            throw Self.isAlive(deviceID) ? error : MicrophoneStreamError.deviceNotAvailable
        }
    }

    deinit { close() }

    func start(into ring: MicrophoneSampleRing, onChange: @escaping @MainActor () -> Void) throws {
        guard let unit, tap == nil else { return }
        do {
            let maximum = max(4096, Self.largestBlock(deviceID))
            try Self.set(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, UInt32(maximum), "setting the block size")
            let tap = MicrophoneTap(
                unit: unit, bus: Self.inputBus, ring: ring, deviceChannels: deviceChannels,
                chosen: layout.channels, maximumFrames: maximum)
            self.tap = tap
            // `close` disposes of the unit before it lets go of the tap.
            let callback = AURenderCallbackStruct(
                inputProc: { context, flags, time, _, frames, _ in
                    Unmanaged<MicrophoneTap>.fromOpaque(context).takeUnretainedValue()
                        .pull(flags: flags, time: time, frames: frames)
                },
                inputProcRefCon: Unmanaged.passUnretained(tap).toOpaque())
            try Self.set(unit, kAudioOutputUnitProperty_SetInputCallback, kAudioUnitScope_Global, 0, callback, "connecting the input")
            watch(onChange)
            try Self.check(AudioUnitInitialize(unit), "preparing the input unit")
            try Self.check(AudioOutputUnitStart(unit), "starting the input unit")
        } catch {
            close()
            throw Self.isAlive(deviceID) ? error : MicrophoneStreamError.deviceNotAvailable
        }
    }

    func close() {
        for var watch in watches {
            AudioObjectRemovePropertyListenerBlock(watch.object, &watch.address, .main, watch.block)
        }
        watches = []
        guard let unit else { return }
        self.unit = nil
        AudioOutputUnitStop(unit)
        AudioUnitUninitialize(unit)
        AudioComponentInstanceDispose(unit)
        tap = nil
    }

    // MARK: - Changes under a running unit

    /// The unit keeps the format it was opened with, so a new rate (a headset changing profile,
    /// another app's choice) or channel count needs a new unit; so does a restarted audio server.
    private func watch(_ onChange: @escaping @MainActor () -> Void) {
        let device: [(AudioObjectPropertySelector, AudioObjectPropertyScope)] = [
            (kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal),
            (kAudioDevicePropertyStreamConfiguration, kAudioObjectPropertyScopeInput),
            (kAudioDevicePropertyDeviceIsAlive, kAudioObjectPropertyScopeGlobal),
        ]
        let opened = Self.shape(deviceID)
        for (selector, scope) in device {
            addWatch(deviceID, selector, scope) { [weak self] _, _ in
                MainActor.assumeIsolated {
                    guard let self, self.unit != nil else { return }
                    guard !Self.isAlive(self.deviceID) || Self.shape(self.deviceID) != opened else { return }
                    onChange()
                }
            }
        }
        addWatch(
            AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyServiceRestarted, kAudioObjectPropertyScopeGlobal)
        { [weak self] _, _ in
            MainActor.assumeIsolated {
                guard self?.unit != nil else { return }
                onChange()
            }
        }
    }

    private func addWatch(
        _ object: AudioObjectID, _ selector: AudioObjectPropertySelector, _ scope: AudioObjectPropertyScope,
        _ block: @escaping AudioObjectPropertyListenerBlock)
    {
        var address = Self.address(selector, scope)
        let status = AudioObjectAddPropertyListenerBlock(object, &address, .main, block)
        guard status == noErr else {
            log("a microphone change can't be watched (\(status))")
            return
        }
        watches.append((object, address, block))
    }

    // MARK: - Core Audio properties

    private struct Shape: Equatable {
        let sampleRate: Double?
        let channels: Int
    }

    private static func shape(_ device: AudioDeviceID) -> Shape {
        var channels = 0
        var address = address(kAudioDevicePropertyStreamConfiguration, kAudioObjectPropertyScopeInput)
        var size: UInt32 = 0
        if AudioObjectGetPropertyDataSize(device, &address, 0, nil, &size) == noErr, size > 0 {
            let memory = UnsafeMutableRawPointer.allocate(
                byteCount: Int(size), alignment: MemoryLayout<AudioBufferList>.alignment)
            defer { memory.deallocate() }
            if AudioObjectGetPropertyData(device, &address, 0, nil, &size, memory) == noErr {
                let streams = UnsafeMutableAudioBufferListPointer(memory.assumingMemoryBound(to: AudioBufferList.self))
                channels = streams.reduce(0) { $0 + Int($1.mNumberChannels) }
            }
        }
        return Shape(
            sampleRate: read(device, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal, Double(0)),
            channels: channels)
    }

    private static func isAlive(_ device: AudioDeviceID) -> Bool {
        device != kAudioObjectUnknown
            && read(device, kAudioDevicePropertyDeviceIsAlive, kAudioObjectPropertyScopeGlobal, UInt32(0)) ?? 0 != 0
    }

    private static func preferredPair(_ device: AudioDeviceID) -> (UInt32, UInt32)? {
        read(device, kAudioDevicePropertyPreferredChannelsForStereo, kAudioObjectPropertyScopeInput, (UInt32(0), UInt32(0)))
    }

    /// The largest block the device can be set to, by any app, while JT listens.
    private static func largestBlock(_ device: AudioDeviceID) -> Int {
        let range = read(
            device, kAudioDevicePropertyBufferFrameSizeRange, kAudioObjectPropertyScopeInput, AudioValueRange())
        return Int(min(max(range?.mMaximum ?? 0, 0), 65536))
    }

    private static func address(
        _ selector: AudioObjectPropertySelector, _ scope: AudioObjectPropertyScope) -> AudioObjectPropertyAddress
    {
        AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    }

    private static func read<Value>(
        _ object: AudioObjectID, _ selector: AudioObjectPropertySelector, _ scope: AudioObjectPropertyScope,
        _ empty: Value) -> Value?
    {
        var address = address(selector, scope)
        var value = empty
        var size = UInt32(MemoryLayout<Value>.size)
        let status = withUnsafeMutablePointer(to: &value) {
            AudioObjectGetPropertyData(object, &address, 0, nil, &size, $0)
        }
        return status == noErr ? value : nil
    }

    private static func status<Value>(
        setting unit: AudioUnit, _ property: AudioUnitPropertyID, _ scope: AudioUnitScope,
        _ element: AudioUnitElement, _ value: Value) -> OSStatus
    {
        withUnsafePointer(to: value) {
            AudioUnitSetProperty(unit, property, scope, element, $0, UInt32(MemoryLayout<Value>.size))
        }
    }

    private static func set<Value>(
        _ unit: AudioUnit, _ property: AudioUnitPropertyID, _ scope: AudioUnitScope,
        _ element: AudioUnitElement, _ value: Value, _ step: String) throws
    {
        try check(status(setting: unit, property, scope, element, value), step)
    }

    private static func check(_ status: OSStatus, _ step: String) throws {
        guard status == noErr else { throw MicrophoneStreamError.unitFailed(step: step, status: status) }
    }
}

/// The audio thread's side of the unit. All its memory is taken before the unit starts; `pull`
/// only renders and copies.
private final class MicrophoneTap {
    private let unit: AudioUnit
    private let bus: AudioUnitElement
    private let ring: MicrophoneSampleRing
    private let maximumFrames: Int
    private let deviceChannels: Int
    private let samples: UnsafeMutablePointer<Float>
    private let buffers: UnsafeMutableAudioBufferListPointer
    private let chosen: UnsafeMutablePointer<UnsafeMutablePointer<Float>>

    init(
        unit: AudioUnit, bus: AudioUnitElement, ring: MicrophoneSampleRing, deviceChannels: Int,
        chosen channels: [Int], maximumFrames: Int)
    {
        self.unit = unit
        self.bus = bus
        self.ring = ring
        self.maximumFrames = maximumFrames
        self.deviceChannels = deviceChannels
        samples = .allocate(capacity: deviceChannels * maximumFrames)
        samples.initialize(repeating: 0, count: deviceChannels * maximumFrames)
        buffers = AudioBufferList.allocate(maximumBuffers: deviceChannels)
        chosen = .allocate(capacity: channels.count)
        for (index, channel) in channels.enumerated() {
            (chosen + index).initialize(to: samples + channel * maximumFrames)
        }
    }

    deinit {
        chosen.deallocate()
        free(buffers.unsafeMutablePointer)
        samples.deallocate()
    }

    func pull(
        flags: UnsafeMutablePointer<AudioUnitRenderActionFlags>, time: UnsafePointer<AudioTimeStamp>,
        frames: UInt32) -> OSStatus
    {
        let count = Int(frames)
        guard count <= maximumFrames else {
            ring.noteLost(count)
            return noErr
        }
        // Rendering may change the list, so it is filled in anew for each block.
        for channel in 0..<deviceChannels {
            buffers[channel] = AudioBuffer(
                mNumberChannels: 1,
                mDataByteSize: frames * UInt32(MemoryLayout<Float>.size),
                mData: UnsafeMutableRawPointer(samples + channel * maximumFrames))
        }
        let status = AudioUnitRender(unit, flags, time, bus, frames, buffers.unsafeMutablePointer)
        guard status == noErr else {
            ring.noteRenderFailure()
            return status
        }
        ring.write(chosen, frames: count)
        return noErr
    }
}
