import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation
import ObjectiveC

enum MouseButtonKind: String, CaseIterable, Sendable {
    case left
    case right
    case middle

    var cgButton: CGMouseButton {
        switch self {
        case .left: .left
        case .right: .right
        case .middle: .center
        }
    }

    var downEventType: CGEventType {
        switch self {
        case .left: .leftMouseDown
        case .right: .rightMouseDown
        case .middle: .otherMouseDown
        }
    }

    var upEventType: CGEventType {
        switch self {
        case .left: .leftMouseUp
        case .right: .rightMouseUp
        case .middle: .otherMouseUp
        }
    }

    var buttonNumber: Int64 {
        switch self {
        case .left: 0
        case .right: 1
        case .middle: 2
        }
    }
}

enum RoutedMouseEventKind: Equatable, Sendable {
    case moved
    case down
    case up
}

enum RoutedMousePointKind: Equatable, Sendable {
    case target
    case primer
}

struct RoutedMouseEventStep: Equatable, Sendable {
    let kind: RoutedMouseEventKind
    let pointKind: RoutedMousePointKind
    let clickState: Int64
    let phase: Int64
    let buttonNumber: Int64
    let delayAfter: TimeInterval
}

// WindowServer fields shared by exact-window routed events.
enum RoutedWindowEventField {
    static let targetPID: UInt32 = 40
    static let windowNumber: UInt32 = 51
}

// Mouse-specific fields required by the routed pointer path.
private enum RoutedMouseEventField {
    static let gesturePhase: UInt32 = 0
    static let clickState: UInt32 = 1
    static let buttonNumber: UInt32 = 3
    static let subtype: UInt32 = 7
    static let eventGroupID: UInt32 = 58
    static let windowUnderPointer: UInt32 = 91
    static let handlingWindowUnderPointer: UInt32 = 92
}

func routedKeyboardRoutingFields(
    pid: pid_t,
    windowID: CGWindowID
) -> [(UInt32, Int64)] {
    [
        (RoutedWindowEventField.targetPID, Int64(pid)),
        (RoutedWindowEventField.windowNumber, Int64(windowID)),
    ]
}

func scrollPrimerRoutingFields(
    pid: pid_t,
    windowID: CGWindowID,
    eventGroupID: Int64
) -> [(UInt32, Int64)] {
    let windowIDValue = Int64(windowID)
    return [
        (RoutedMouseEventField.clickState, 0),
        (RoutedMouseEventField.buttonNumber, 0),
        (RoutedMouseEventField.subtype, 3),
        (RoutedWindowEventField.targetPID, Int64(pid)),
        (RoutedWindowEventField.windowNumber, windowIDValue),
        (RoutedMouseEventField.eventGroupID, eventGroupID),
        (RoutedMouseEventField.windowUnderPointer, windowIDValue),
        (RoutedMouseEventField.handlingWindowUnderPointer, windowIDValue),
    ]
}

func scrollWheelRoutingFields(pid: pid_t, windowID: CGWindowID) -> [(UInt32, Int64)] {
    let windowIDValue = Int64(windowID)
    return [
        (RoutedWindowEventField.targetPID, Int64(pid)),
        (RoutedWindowEventField.windowNumber, windowIDValue),
        (RoutedMouseEventField.windowUnderPointer, windowIDValue),
        (RoutedMouseEventField.handlingWindowUnderPointer, windowIDValue),
    ]
}

func routedLeftButtonConditioningPlan() -> [RoutedMouseEventStep] {
    [
        RoutedMouseEventStep(
            kind: .moved,
            pointKind: .target,
            clickState: 0,
            phase: 2,
            buttonNumber: MouseButtonKind.left.buttonNumber,
            delayAfter: 0
        ),
        RoutedMouseEventStep(
            kind: .down,
            pointKind: .primer,
            clickState: 1,
            phase: 1,
            buttonNumber: MouseButtonKind.left.buttonNumber,
            delayAfter: 0
        ),
        RoutedMouseEventStep(
            kind: .up,
            pointKind: .primer,
            clickState: 1,
            phase: 2,
            buttonNumber: MouseButtonKind.left.buttonNumber,
            delayAfter: 0
        ),
    ]
}

func routedClickEventPlan(button: MouseButtonKind, clickCount: Int) throws -> [RoutedMouseEventStep] {
    guard clickCount >= 1 else {
        throw ComputerUseError.invalidArguments("click_count must be at least 1.")
    }

    if button == .left, clickCount <= 2 {
        var steps = routedLeftButtonConditioningPlan()

        for pairIndex in 1...clickCount {
            steps.append(
                RoutedMouseEventStep(
                    kind: .down,
                    pointKind: .target,
                    clickState: Int64(pairIndex),
                    phase: 3,
                    buttonNumber: button.buttonNumber,
                    delayAfter: 0.001
                )
            )
            steps.append(
                RoutedMouseEventStep(
                    kind: .up,
                    pointKind: .target,
                    clickState: Int64(pairIndex),
                    phase: 3,
                    buttonNumber: button.buttonNumber,
                    delayAfter: pairIndex < clickCount ? 0.080 : 0
                )
            )
        }
        return steps
    }

    var steps = [
        RoutedMouseEventStep(
            kind: .moved,
            pointKind: .target,
            clickState: 0,
            phase: 0,
            buttonNumber: button.buttonNumber,
            delayAfter: 0.012
        ),
    ]
    for pairIndex in 1...clickCount {
        steps.append(
            RoutedMouseEventStep(
                kind: .down,
                pointKind: .target,
                clickState: Int64(pairIndex),
                phase: 0,
                buttonNumber: button.buttonNumber,
                delayAfter: 0.028
            )
        )
        steps.append(
            RoutedMouseEventStep(
                kind: .up,
                pointKind: .target,
                clickState: Int64(pairIndex),
                phase: 0,
                buttonNumber: button.buttonNumber,
                delayAfter: pairIndex < clickCount ? 0.080 : 0
            )
        )
    }
    return steps
}

struct RoutedPointerCapability: Equatable, Sendable {
    let missingSymbols: [String]

    var isAvailable: Bool { missingSymbols.isEmpty }

    var unavailableReason: String {
        missingSymbols.isEmpty
            ? "available"
            : "missing private pointer symbols: \(missingSymbols.joined(separator: ", "))"
    }
}

struct RoutedScrollCapability: Equatable, Sendable {
    let missingSymbols: [String]

    var isAvailable: Bool { missingSymbols.isEmpty }

    var unavailableReason: String {
        missingSymbols.isEmpty
            ? "available"
            : "missing scroll routing symbols: \(missingSymbols.joined(separator: ", "))"
    }
}

struct RoutedKeyboardCapability: Equatable, Sendable {
    let missingSymbols: [String]

    var isAvailable: Bool { missingSymbols.isEmpty }

    var unavailableReason: String {
        missingSymbols.isEmpty
            ? "available"
            : "missing keyboard routing symbols: \(missingSymbols.joined(separator: ", "))"
    }
}

struct TargetedCommandWindowCapability: Equatable, Sendable {
    let missingSymbols: [String]

    var isAvailable: Bool { missingSymbols.isEmpty }

    var unavailableReason: String {
        missingSymbols.isEmpty
            ? "available"
            : "missing command-window symbols: \(missingSymbols.joined(separator: ", "))"
    }
}

enum ForegroundRestorationStatus: String, Equatable, Sendable {
    case notRequired = "not_required"
    case restored
    case failed
}

struct ForegroundSessionStartError: Error, LocalizedError, Sendable {
    let message: String
    let activationMayHaveOccurred: Bool
    let restorationStatus: ForegroundRestorationStatus

    var errorDescription: String? { message }
}

final class VerifiedForegroundSession: @unchecked Sendable {
    let activated: Bool
    private let restoreImplementation: () -> ForegroundRestorationStatus
    private let lock = NSLock()
    private var result: ForegroundRestorationStatus?

    init(
        activated: Bool,
        restore: @escaping () -> ForegroundRestorationStatus
    ) {
        self.activated = activated
        self.restoreImplementation = restore
    }

    func restore() -> ForegroundRestorationStatus {
        lock.lock()
        if let result {
            lock.unlock()
            return result
        }
        lock.unlock()

        let restored = restoreImplementation()
        lock.lock()
        result = restored
        lock.unlock()
        return restored
    }
}

struct SyntheticTargetFocusCommand: Equatable, Sendable {
    let processSerialNumber: [UInt8]
    let windowID: CGWindowID
    let focused: Bool
}

struct SyntheticTargetFocusPlan: Equatable, Sendable {
    let focusTarget: SyntheticTargetFocusCommand
    let defocusTarget: SyntheticTargetFocusCommand
}

func syntheticTargetFocusPlan(
    processSerialNumber: [UInt8],
    windowID: CGWindowID
) -> SyntheticTargetFocusPlan {
    SyntheticTargetFocusPlan(
        focusTarget: SyntheticTargetFocusCommand(
            processSerialNumber: processSerialNumber,
            windowID: windowID,
            focused: true
        ),
        defocusTarget: SyntheticTargetFocusCommand(
            processSerialNumber: processSerialNumber,
            windowID: windowID,
            focused: false
        )
    )
}

func syntheticTargetFocusRecord(windowID: CGWindowID, focused: Bool) -> [UInt8] {
    var record = [UInt8](repeating: 0, count: 0xF8)
    record[0x04] = 0xF8
    record[0x08] = 0x0D
    record[0x3C] = UInt8(truncatingIfNeeded: windowID)
    record[0x3D] = UInt8(truncatingIfNeeded: windowID >> 8)
    record[0x3E] = UInt8(truncatingIfNeeded: windowID >> 16)
    record[0x3F] = UInt8(truncatingIfNeeded: windowID >> 24)
    record[0x8A] = focused ? 0x01 : 0x02
    return record
}

// Synthesized make-key record used by WindowServer window managers. The two
// record types are posted in order without invoking a foregrounding API.
func syntheticCommandWindowRecord(
    windowID: CGWindowID,
    eventType: UInt8
) -> [UInt8] {
    var record = [UInt8](repeating: 0, count: 0xF8)
    record[0x04] = 0xF8
    record[0x08] = eventType
    for index in 0x20..<0x30 {
        record[index] = 0xFF
    }
    record[0x3A] = 0x10
    record[0x3C] = UInt8(truncatingIfNeeded: windowID)
    record[0x3D] = UInt8(truncatingIfNeeded: windowID >> 8)
    record[0x3E] = UInt8(truncatingIfNeeded: windowID >> 16)
    record[0x3F] = UInt8(truncatingIfNeeded: windowID >> 24)
    return record
}

func syntheticCommandWindowRecords(
    windowID: CGWindowID
) -> [[UInt8]] {
    [
        syntheticCommandWindowRecord(
            windowID: windowID,
            eventType: 0x01
        ),
        syntheticCommandWindowRecord(
            windowID: windowID,
            eventType: 0x02
        ),
    ]
}

func requireRoutedPointerCapability(_ capability: RoutedPointerCapability) throws {
    guard capability.isAvailable else {
        throw ComputerUseError.stateUnavailable(
            "Background routed pointer interaction is unavailable: \(capability.unavailableReason)."
        )
    }
}

func requireRoutedScrollCapability(_ capability: RoutedScrollCapability) throws {
    guard capability.isAvailable else {
        throw ComputerUseError.stateUnavailable(
            "Background routed scroll is unavailable: \(capability.unavailableReason)."
        )
    }
}

func requireRoutedKeyboardCapability(
    _ capability: RoutedKeyboardCapability
) throws {
    guard capability.isAvailable else {
        throw ComputerUseError.stateUnavailable(
            "Background routed keyboard interaction is unavailable: \(capability.unavailableReason)."
        )
    }
}

func requireTargetedCommandWindowCapability(
    _ capability: TargetedCommandWindowCapability
) throws {
    guard capability.isAvailable else {
        throw ComputerUseError.stateUnavailable(
            "Exact command-window interaction is unavailable: \(capability.unavailableReason)."
        )
    }
}

func routedPointerWindowMatchesTarget(
    windowInfo: [[String: Any]],
    windowID: CGWindowID,
    pid: pid_t
) -> Bool {
    windowInfo.contains { info in
        guard
            let number = info[kCGWindowNumber as String] as? NSNumber,
            number.uint32Value == windowID,
            let ownerPID = info[kCGWindowOwnerPID as String] as? NSNumber,
            ownerPID.int32Value == pid,
            let onScreen = info[kCGWindowIsOnscreen as String] as? NSNumber
        else {
            return false
        }

        return onScreen.boolValue
    }
}

func routedKeyboardWindowMatchesTarget(
    windowInfo: [[String: Any]],
    windowID: CGWindowID,
    pid: pid_t
) -> Bool {
    windowInfo.contains { info in
        guard
            routedPointerWindowMatchesTarget(
                windowInfo: [info],
                windowID: windowID,
                pid: pid
            ),
            let layer = info[kCGWindowLayer as String] as? NSNumber
        else {
            return false
        }
        return layer.intValue == 0
    }
}

enum SkyLightEventPoster {
    struct SyntheticTargetFocusContext: Sendable {
        let targetPSN: [UInt8]
        let targetWindowID: CGWindowID
    }

    private static let skyLightFrameworkPath = "/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight"
    private static let applicationServicesFrameworkPath = "/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices"

    private typealias PostToPidFn = @convention(c) (pid_t, UnsafeMutableRawPointer?) -> Void
    private typealias SetAuthMessageFn = @convention(c) (CGEvent, AnyObject) -> Void
    private typealias SetIntFieldFn = @convention(c) (UnsafeMutableRawPointer?, UInt32, Int64) -> Void
    private typealias SetWindowLocationFn = @convention(c) (UnsafeMutableRawPointer?, Double, Double) -> Void
    private typealias GetProcessForPIDFn = @convention(c) (pid_t, UnsafeMutableRawPointer?) -> Int32
    private typealias PostEventRecordToFn = @convention(c) (UnsafeRawPointer?, UnsafePointer<UInt8>?) -> Int32
    private typealias SetFrontProcessFn = @convention(c) (
        UnsafeRawPointer?,
        CGWindowID,
        UInt32
    ) -> Int32
    private typealias GetFrontProcessFn = @convention(c) (UnsafeMutableRawPointer?) -> Int32
    private typealias FactoryMsgSendFn = @convention(c) (
        AnyObject,
        Selector,
        UnsafeMutableRawPointer,
        Int32,
        UInt32
    ) -> AnyObject?

    private static let postToPidFunction: PostToPidFn? =
        resolveSymbol("SLEventPostToPid", as: PostToPidFn.self)

    private static let setAuthMessageFunction: SetAuthMessageFn? =
        resolveSymbol("SLEventSetAuthenticationMessage", as: SetAuthMessageFn.self)

    private static let setIntegerFieldFunction: SetIntFieldFn? =
        resolveSymbol("SLEventSetIntegerValueField", as: SetIntFieldFn.self)

    private static let setWindowLocationFunction: SetWindowLocationFn? =
        resolveSymbol("CGEventSetWindowLocation", as: SetWindowLocationFn.self)

    private static let postEventRecordToFunction: PostEventRecordToFn? =
        resolveSymbol("SLPSPostEventRecordTo", as: PostEventRecordToFn.self)

    private static let getProcessForPIDFunction: GetProcessForPIDFn? =
        resolveSymbol(
            "GetProcessForPID",
            frameworkPath: applicationServicesFrameworkPath,
            as: GetProcessForPIDFn.self
        )

    private static let setFrontProcessFunction: SetFrontProcessFn? =
        resolveSymbol(
            "SLPSSetFrontProcessWithOptions",
            as: SetFrontProcessFn.self
        )

    private static let getFrontProcessFunction: GetFrontProcessFn? =
        resolveSymbol("_SLPSGetFrontProcess", as: GetFrontProcessFn.self)

    private static let factoryMessageSendFunction: FactoryMsgSendFn? =
        resolveSymbol("objc_msgSend", as: FactoryMsgSendFn.self)

    static let routedPointerCapability = RoutedPointerCapability(
        missingSymbols: [
            postToPidFunction == nil ? "SLEventPostToPid" : nil,
            setIntegerFieldFunction == nil ? "SLEventSetIntegerValueField" : nil,
            setWindowLocationFunction == nil ? "CGEventSetWindowLocation" : nil,
            postEventRecordToFunction == nil ? "SLPSPostEventRecordTo" : nil,
            getProcessForPIDFunction == nil ? "GetProcessForPID" : nil,
        ].compactMap { $0 }
    )

    static let routedScrollCapability = RoutedScrollCapability(
        missingSymbols: [
            setIntegerFieldFunction == nil ? "SLEventSetIntegerValueField" : nil,
            setWindowLocationFunction == nil ? "CGEventSetWindowLocation" : nil,
        ].compactMap { $0 }
    )

    static let routedKeyboardCapability = RoutedKeyboardCapability(
        missingSymbols: [
            postToPidFunction == nil ? "SLEventPostToPid" : nil,
            setIntegerFieldFunction == nil
                ? "SLEventSetIntegerValueField"
                : nil,
        ].compactMap { $0 }
    )

    static let targetedCommandWindowCapability =
        TargetedCommandWindowCapability(
            missingSymbols: [
                postEventRecordToFunction == nil
                    ? "SLPSPostEventRecordTo"
                    : nil,
                getProcessForPIDFunction == nil ? "GetProcessForPID" : nil,
            ].compactMap { $0 }
        )

    @discardableResult
    static func postToPid(
        _ pid: pid_t,
        event: CGEvent,
        attachAuthMessage: Bool
    ) -> Bool {
        guard let postToPidFunction else {
            return false
        }

        if attachAuthMessage {
            attachAuthenticationMessage(to: event, pid: pid)
        }

        postToPidFunction(pid, eventPointer(event))
        return true
    }

    @discardableResult
    static func setIntegerField(_ event: CGEvent, field: UInt32, value: Int64) -> Bool {
        guard let setIntegerFieldFunction else {
            return false
        }

        setIntegerFieldFunction(eventPointer(event), field, value)
        return true
    }

    @discardableResult
    static func setWindowLocation(_ event: CGEvent, _ point: CGPoint) -> Bool {
        guard let setWindowLocationFunction else {
            return false
        }

        setWindowLocationFunction(eventPointer(event), point.x, point.y)
        return true
    }

    @discardableResult
    static func beginSyntheticTargetFocus(
        targetPID: pid_t,
        windowID: CGWindowID
    ) -> SyntheticTargetFocusContext? {
        guard let context = beginSyntheticTargetFocusImmediately(
            targetPID: targetPID,
            windowID: windowID
        ) else {
            return nil
        }
        Thread.sleep(forTimeInterval: 0.040)
        return context
    }

    @discardableResult
    static func beginSyntheticTargetFocusImmediately(
        targetPID: pid_t,
        windowID: CGWindowID
    ) -> SyntheticTargetFocusContext? {
        guard let targetPSN = processSerialNumber(for: targetPID) else {
            return nil
        }

        guard postSyntheticTargetFocus(
            targetPSN: targetPSN,
            windowID: windowID,
            focused: true
        ) else {
            return nil
        }

        return SyntheticTargetFocusContext(
            targetPSN: targetPSN,
            targetWindowID: windowID
        )
    }

    @discardableResult
    static func endSyntheticTargetFocus(_ context: SyntheticTargetFocusContext) -> Bool {
        guard endSyntheticTargetFocusImmediately(context) else {
            return false
        }
        Thread.sleep(forTimeInterval: 0.040)
        return true
    }

    @discardableResult
    static func endSyntheticTargetFocusImmediately(
        _ context: SyntheticTargetFocusContext
    ) -> Bool {
        guard postSyntheticTargetFocus(
            targetPSN: context.targetPSN,
            windowID: context.targetWindowID,
            focused: false
        ) else {
            return false
        }
        return true
    }

    @discardableResult
    static func setSyntheticTargetFocus(
        targetPID: pid_t,
        windowID: CGWindowID,
        focused: Bool
    ) -> Bool {
        guard setSyntheticTargetFocusImmediately(
            targetPID: targetPID,
            windowID: windowID,
            focused: focused
        ) else {
            return false
        }
        Thread.sleep(forTimeInterval: 0.040)
        return true
    }

    @discardableResult
    static func setSyntheticTargetFocusImmediately(
        targetPID: pid_t,
        windowID: CGWindowID,
        focused: Bool
    ) -> Bool {
        guard let targetPSN = processSerialNumber(for: targetPID),
              postSyntheticTargetFocus(
                  targetPSN: targetPSN,
                  windowID: windowID,
                  focused: focused
              )
        else {
            return false
        }
        return true
    }

    @discardableResult
    static func makeSyntheticKeyWindow(
        targetPID: pid_t,
        windowID: CGWindowID
    ) -> Bool {
        guard makeSyntheticKeyWindowImmediately(
            targetPID: targetPID,
            windowID: windowID
        ) else {
            return false
        }
        Thread.sleep(forTimeInterval: 0.040)
        return true
    }

    @discardableResult
    static func makeSyntheticKeyWindowImmediately(
        targetPID: pid_t,
        windowID: CGWindowID
    ) -> Bool {
        guard let postEventRecordToFunction,
              let targetPSN = processSerialNumber(for: targetPID)
        else {
            return false
        }

        let posted = targetPSN.withUnsafeBytes { target in
            for record in syntheticCommandWindowRecords(
                windowID: windowID
            ) {
                let status = record.withUnsafeBufferPointer {
                    postEventRecordToFunction(
                        target.baseAddress!,
                        $0.baseAddress!
                    )
                }
                guard status == 0 else { return false }
            }
            return true
        }
        return posted
    }

    static func beginVerifiedForegroundSession(
        targetPID: pid_t,
        windowID: CGWindowID
    ) throws -> VerifiedForegroundSession {
        try Task.checkCancellation()
        guard windowID != 0 else {
            throw ComputerUseError.invalidArguments(
                "Foreground type_text requires a nonzero exact window ID."
            )
        }
        guard let setFrontProcessFunction,
              let getFrontProcessFunction,
              let targetPSN = processSerialNumber(for: targetPID)
        else {
            throw ComputerUseError.stateUnavailable(
                "Verified foreground delivery is unavailable because the required WindowServer foreground APIs could not be resolved."
            )
        }

        var previousPSN = [UInt8](repeating: 0, count: 8)
        guard previousPSN.withUnsafeMutableBytes({ bytes in
            getFrontProcessFunction(bytes.baseAddress) == 0
        }),
            let previousPID = processIdentifier(for: previousPSN)
        else {
            throw ComputerUseError.stateUnavailable(
                "Foreground type_text could not identify the actual frontmost process, so it refused before changing focus."
            )
        }

        let previousWindowID = SystemComputerUseWindowInspector()
            .focusedWindow(processIdentifier: previousPID)?
            .windowID

        if previousPSN == targetPSN, previousWindowID == windowID {
            return VerifiedForegroundSession(
                activated: false,
                restore: { .notRequired }
            )
        }
        guard let previousWindowID, previousWindowID != 0 else {
            throw ComputerUseError.stateUnavailable(
                "Foreground type_text could not capture the exact prior frontmost window, so it refused before changing focus."
            )
        }

        let restorePrevious: () -> ForegroundRestorationStatus = {
            let frontStatus = previousPSN.withUnsafeBytes { previous in
                setFrontProcessFunction(
                    previous.baseAddress,
                    previousWindowID,
                    0x400
                )
            }
            guard frontStatus == 0 else {
                return .failed
            }
            let keyStatus = previousPSN.withUnsafeBytes { previous in
                setFrontProcessFunction(
                    previous.baseAddress,
                    previousWindowID,
                    0x200
                )
            }
            guard keyStatus == 0,
                  makeSyntheticKeyWindowImmediately(
                      targetPID: previousPID,
                      windowID: previousWindowID
                  ),
                  awaitFrontAndFocusedWindow(
                      processIdentifier: previousPID,
                      processSerialNumber: previousPSN,
                      windowID: previousWindowID,
                      honorCancellation: false
                  )
            else {
                return .failed
            }
            return .restored
        }

        let frontStatus = targetPSN.withUnsafeBytes { target in
            setFrontProcessFunction(target.baseAddress, windowID, 0x400)
        }
        guard frontStatus == 0 else {
            let restorationStatus = restorePrevious()
            throw ForegroundSessionStartError(
                message: "WindowServer rejected foreground activation for the exact target window; no text was posted.",
                activationMayHaveOccurred: true,
                restorationStatus: restorationStatus
            )
        }
        let keyStatus = targetPSN.withUnsafeBytes { target in
            setFrontProcessFunction(target.baseAddress, windowID, 0x200)
        }
        guard keyStatus == 0,
              makeSyntheticKeyWindowImmediately(
                targetPID: targetPID,
                windowID: windowID
              ),
                  awaitFrontAndFocusedWindow(
                      processIdentifier: targetPID,
                      processSerialNumber: targetPSN,
                      windowID: windowID,
                      honorCancellation: true
                  )
        else {
            let restorationStatus = restorePrevious()
            throw ForegroundSessionStartError(
                message: "The exact target window did not become frontmost and focused; foreground type_text posted no text.",
                activationMayHaveOccurred: true,
                restorationStatus: restorationStatus
            )
        }

        return VerifiedForegroundSession(
            activated: true,
            restore: restorePrevious
        )
    }

    static func actualFrontmostProcessIdentifier() -> pid_t? {
        guard let getFrontProcessFunction else {
            return nil
        }
        var processSerialNumber = [UInt8](repeating: 0, count: 8)
        guard processSerialNumber.withUnsafeMutableBytes({ bytes in
            getFrontProcessFunction(bytes.baseAddress) == 0
        }) else {
            return nil
        }
        return processIdentifier(for: processSerialNumber)
    }

    private static func awaitFrontAndFocusedWindow(
        processIdentifier: pid_t,
        processSerialNumber: [UInt8],
        windowID: CGWindowID,
        honorCancellation: Bool
    ) -> Bool {
        guard let getFrontProcessFunction else {
            return false
        }
        let deadline = ProcessInfo.processInfo.systemUptime + 0.400
        repeat {
            if honorCancellation, Task.isCancelled {
                return false
            }
            var frontPSN = [UInt8](repeating: 0, count: 8)
            let frontMatches = frontPSN.withUnsafeMutableBytes { bytes in
                getFrontProcessFunction(bytes.baseAddress) == 0
            } && frontPSN == processSerialNumber
            if frontMatches,
               SystemComputerUseWindowInspector().focusedWindow(
                processIdentifier: processIdentifier
               )?.windowID == windowID
            {
                return true
            }
            guard ProcessInfo.processInfo.systemUptime < deadline else {
                return false
            }
            Thread.sleep(forTimeInterval: 0.010)
        } while true
    }

    private static func processIdentifier(
        for processSerialNumber: [UInt8]
    ) -> pid_t? {
        NSWorkspace.shared.runningApplications.first { application in
            self.processSerialNumber(for: application.processIdentifier)
                == processSerialNumber
        }?.processIdentifier
    }

    private static func postSyntheticTargetFocus(
        targetPSN: [UInt8],
        windowID: CGWindowID,
        focused: Bool
    ) -> Bool {
        guard let postEventRecordToFunction else {
            return false
        }

        let eventRecord = syntheticTargetFocusRecord(windowID: windowID, focused: focused)
        return targetPSN.withUnsafeBytes { target in
            eventRecord.withUnsafeBufferPointer { record in
                postEventRecordToFunction(target.baseAddress!, record.baseAddress!)
            }
        } == 0
    }

    private static func processSerialNumber(for pid: pid_t) -> [UInt8]? {
        guard let getProcessForPIDFunction else {
            return nil
        }
        var processSerialNumber = [UInt8](repeating: 0, count: 8)
        guard processSerialNumber.withUnsafeMutableBytes({ bytes in
            getProcessForPIDFunction(pid, bytes.baseAddress)
        }) == 0 else {
            return nil
        }
        return processSerialNumber
    }

    private static func attachAuthenticationMessage(to event: CGEvent, pid: pid_t) {
        guard
            let setAuthMessageFunction,
            let factoryMessageSendFunction,
            let messageClass = NSClassFromString("SLSEventAuthenticationMessage")
        else {
            return
        }

        let selector = NSSelectorFromString("messageWithEventRecord:pid:version:")
        guard
            messageClass.responds(to: selector),
            let eventRecord = extractEventRecord(from: event),
            let message = factoryMessageSendFunction(
                messageClass as AnyObject,
                selector,
                eventRecord,
                pid,
                0
            )
        else {
            return
        }

        setAuthMessageFunction(event, message)
    }

    private static func extractEventRecord(from event: CGEvent) -> UnsafeMutableRawPointer? {
        let base = Unmanaged.passUnretained(event).toOpaque()
        for offset in [24, 32, 16] {
            let slot = base
                .advanced(by: offset)
                .assumingMemoryBound(to: UnsafeMutableRawPointer?.self)
            if let pointer = slot.pointee {
                return pointer
            }
        }
        return nil
    }

    private static func eventPointer(_ event: CGEvent) -> UnsafeMutableRawPointer {
        Unmanaged.passUnretained(event).toOpaque()
    }

    private static func resolveSymbol<T>(
        _ name: String,
        frameworkPath: String = skyLightFrameworkPath,
        as _: T.Type
    ) -> T? {
        let handle = dlopen(frameworkPath, RTLD_LAZY | RTLD_GLOBAL)
        guard let pointer = handle.flatMap({ dlsym($0, name) })
            ?? dlsym(UnsafeMutableRawPointer(bitPattern: -2), name)
        else {
            return nil
        }
        return unsafeBitCast(pointer, to: T.self)
    }
}

enum RoutedWindowInputDispatchGate {
    private final class Entry: @unchecked Sendable {
        let semaphore = DispatchSemaphore(value: 1)
        var retainCount = 0
    }

    private static let lock = NSLock()
    private nonisolated(unsafe) static var entries: [pid_t: Entry] = [:]

    static func acquire(processIdentifier: pid_t) {
        retainedEntry(processIdentifier: processIdentifier).semaphore.wait()
    }

    static func acquireCancellable(processIdentifier: pid_t) throws {
        let entry = retainedEntry(processIdentifier: processIdentifier)
        while entry.semaphore.wait(
            timeout: .now() + .milliseconds(50)
        ) == .timedOut {
            if Task.isCancelled {
                releaseReference(
                    entry,
                    processIdentifier: processIdentifier
                )
                throw CancellationError()
            }
        }
        if Task.isCancelled {
            entry.semaphore.signal()
            releaseReference(entry, processIdentifier: processIdentifier)
            throw CancellationError()
        }
    }

    static func release(processIdentifier: pid_t) {
        lock.lock()
        guard let entry = entries[processIdentifier] else {
            lock.unlock()
            preconditionFailure("Released an unacquired routed-input PID slot.")
        }
        lock.unlock()
        entry.semaphore.signal()
        releaseReference(entry, processIdentifier: processIdentifier)
    }

    private static func retainedEntry(processIdentifier: pid_t) -> Entry {
        lock.lock()
        defer { lock.unlock() }
        let entry = entries[processIdentifier] ?? Entry()
        entries[processIdentifier] = entry
        entry.retainCount += 1
        return entry
    }

    private static func releaseReference(
        _ entry: Entry,
        processIdentifier: pid_t
    ) {
        lock.lock()
        defer { lock.unlock() }
        precondition(
            entries[processIdentifier] === entry && entry.retainCount > 0,
            "Routed-input PID slot ownership was corrupted."
        )
        entry.retainCount -= 1
        if entry.retainCount == 0 {
            entries.removeValue(forKey: processIdentifier)
        }
    }
}

struct TextSynthesisAssessment: Equatable, Sendable {
    let requestedGraphemes: Int
    let estimatedMilliseconds: Int
    let maximumSafeGraphemes: Int

    var isAllowed: Bool {
        requestedGraphemes <= maximumSafeGraphemes
    }
}

struct TextSynthesisReport: Equatable, Sendable {
    let dispatchedGraphemes: Int
}

struct PhysicalTextKey: Equatable, Sendable {
    let keyCode: CGKeyCode
    let usesShift: Bool
}

struct TextSynthesisDispatchError: Error, LocalizedError, Sendable {
    let dispatchedGraphemes: Int
    let mutationMayHaveOccurred: Bool
    let underlyingDescription: String

    var errorDescription: String? {
        underlyingDescription
    }
}

private enum TextSynthesisDestination {
    case process(pid: pid_t, windowID: CGWindowID?)
    case globalHID
}

enum InputSimulation {
    static let defaultDragDurationMilliseconds = 50
    static let defaultDragSteps = 20
    static let defaultTypeTextDelayMilliseconds = TypeTextConfiguration
        .defaultDelayMilliseconds
    static let maximumTypeTextDelayMilliseconds = TypeTextConfiguration
        .maximumDelayMilliseconds
    // The computer-use call path is synchronous and has no per-call RPC
    // deadline; the enclosing deadline is five minutes. Keep a 100-second
    // bound, with a final two-second drain/verification reserve.
    static let typeTextSynthesisBudgetMilliseconds = 100_000
    static let typeTextVerificationReserveMilliseconds = 2_000
    static let typeTextSchedulingMarginMilliseconds = 0
    private static let typeTextKeyDownGapMilliseconds = 8
    private static let maximumUnicodePayloadUTF16Count = 4_096
    private static let routedPointerPrimerPoint = CGPoint(x: -1, y: -1)

    static func clickRouted(
        at screenPoint: CGPoint,
        windowLocalPoint: CGPoint,
        windowBounds: CGRect,
        windowID: CGWindowID,
        pid: pid_t,
        button: MouseButtonKind,
        clickCount: Int,
        gateAlreadyHeld: Bool = false
    ) throws {
        try requireRoutedPointerCapability(SkyLightEventPoster.routedPointerCapability)
        let eventPlan = try routedClickEventPlan(button: button, clickCount: clickCount)

        if !gateAlreadyHeld {
            try RoutedWindowInputDispatchGate.acquireCancellable(
                processIdentifier: pid
            )
        }
        defer {
            if !gateAlreadyHeld {
                RoutedWindowInputDispatchGate.release(processIdentifier: pid)
            }
        }

        try validateRoutedPointerTarget(
            locations: [(screenPoint, windowLocalPoint)],
            windowBounds: windowBounds,
            windowID: windowID,
            pid: pid
        )

        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.stateUnavailable("Failed to create routed click HID event source.")
        }

        let eventGroupID = makeRoutedMouseEventGroupID()
        try withSyntheticTargetFocusIfNeeded(
            windowID: windowID,
            pid: pid,
            enabled: button == .left
        ) {
            try postRoutedMouseEventSteps(
                eventPlan,
                button: button,
                targetPoint: screenPoint,
                targetWindowLocalPoint: windowLocalPoint,
                source: source,
                pid: pid,
                windowID: windowID,
                eventGroupID: eventGroupID
            )
        }
    }

    private static func validateRoutedPointerTarget(
        locations: [(screenPoint: CGPoint, windowLocalPoint: CGPoint)],
        windowBounds: CGRect,
        windowID: CGWindowID,
        pid: pid_t
    ) throws {
        guard !locations.isEmpty,
              locations.allSatisfy({ location in
                  location.screenPoint.x.isFinite
                      && location.screenPoint.y.isFinite
                      && location.windowLocalPoint.x.isFinite
                      && location.windowLocalPoint.y.isFinite
              }),
              windowBounds.origin.x.isFinite,
              windowBounds.origin.y.isFinite,
              windowBounds.width.isFinite,
              windowBounds.height.isFinite,
              windowBounds.width > 0,
              windowBounds.height > 0
        else {
            throw ComputerUseError.invalidArguments(
                "Background routed pointer interaction requires finite target coordinates and window bounds."
            )
        }

        let localBounds = CGRect(origin: .zero, size: windowBounds.size)
        guard locations.allSatisfy({ location in
            localBounds.contains(location.windowLocalPoint)
                && windowBounds.contains(location.screenPoint)
        }) else {
            throw ComputerUseError.invalidArguments(
                "Background routed pointer target is outside the snapshot window bounds."
            )
        }

        let windowInfo = CGWindowListCopyWindowInfo(
            [.optionIncludingWindow],
            windowID
        ) as? [[String: Any]] ?? []
        guard routedPointerWindowMatchesTarget(
            windowInfo: windowInfo,
            windowID: windowID,
            pid: pid
        ) else {
            throw ComputerUseError.stateUnavailable(
                "The pointer target window is stale, off-screen, or no longer owned by the target app. Run `get_app_state` again."
            )
        }
    }

    private static func postRoutedMouseEventSteps(
        _ steps: [RoutedMouseEventStep],
        button: MouseButtonKind,
        targetPoint: CGPoint,
        targetWindowLocalPoint: CGPoint,
        source: CGEventSource,
        pid: pid_t,
        windowID: CGWindowID,
        eventGroupID: Int64
    ) throws {
        for step in steps {
            let point = step.pointKind == .target ? targetPoint : routedPointerPrimerPoint
            let windowLocalPoint = step.pointKind == .target
                ? targetWindowLocalPoint
                : routedPointerPrimerPoint
            let eventType: CGEventType
            switch step.kind {
            case .moved:
                eventType = .mouseMoved
            case .down:
                eventType = button.downEventType
            case .up:
                eventType = button.upEventType
            }

            guard let event = CGEvent(
                mouseEventSource: source,
                mouseType: eventType,
                mouseCursorPosition: point,
                mouseButton: button.cgButton
            ) else {
                throw ComputerUseError.stateUnavailable(
                    "Failed to create routed mouse event \(eventType.rawValue)."
                )
            }

            try postRoutedMouseEvent(
                event,
                pid: pid,
                windowLocalPoint: windowLocalPoint,
                windowID: windowID,
                eventGroupID: eventGroupID,
                step: step
            )
            if step.delayAfter > 0 {
                Thread.sleep(forTimeInterval: step.delayAfter)
            }
        }
    }

    private static func postRoutedMouseEvent(
        _ event: CGEvent,
        pid: pid_t,
        windowLocalPoint: CGPoint,
        windowID: CGWindowID,
        eventGroupID: Int64,
        step: RoutedMouseEventStep
    ) throws {
        let windowIDValue = Int64(windowID)
        let fields: [(UInt32, Int64)] = [
            (RoutedMouseEventField.gesturePhase, step.phase),
            (RoutedMouseEventField.clickState, step.clickState),
            (RoutedMouseEventField.buttonNumber, step.buttonNumber),
            (RoutedMouseEventField.subtype, 3),
            (RoutedWindowEventField.targetPID, Int64(pid)),
            (RoutedWindowEventField.windowNumber, windowIDValue),
            (RoutedMouseEventField.eventGroupID, eventGroupID),
            (RoutedMouseEventField.windowUnderPointer, windowIDValue),
            (RoutedMouseEventField.handlingWindowUnderPointer, windowIDValue),
        ]
        for (field, value) in fields {
            guard SkyLightEventPoster.setIntegerField(event, field: field, value: value) else {
                throw ComputerUseError.stateUnavailable(
                    "Failed to stamp routed mouse field \(field)."
                )
            }
        }
        guard SkyLightEventPoster.setWindowLocation(event, windowLocalPoint) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to stamp routed mouse window-local location."
            )
        }

        guard SkyLightEventPoster.postToPid(pid, event: event, attachAuthMessage: false) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to post routed mouse event through the window-routed event channel."
            )
        }
    }

    private static func withSyntheticTargetFocusIfNeeded<T>(
        windowID: CGWindowID,
        pid: pid_t,
        enabled: Bool,
        action: () throws -> T
    ) throws -> T {
        guard enabled,
              NSWorkspace.shared.frontmostApplication?.processIdentifier != pid
        else {
            return try action()
        }

        guard let focusContext = SkyLightEventPoster.beginSyntheticTargetFocus(
            targetPID: pid,
            windowID: windowID
        ) else {
            throw ComputerUseError.stateUnavailable(
                "Background routed pointer interaction could not establish target-only synthetic focus."
            )
        }

        let result: T
        do {
            result = try action()
        } catch {
            _ = SkyLightEventPoster.endSyntheticTargetFocus(focusContext)
            throw error
        }

        Thread.sleep(forTimeInterval: 0.100)
        guard SkyLightEventPoster.endSyntheticTargetFocus(focusContext) else {
            throw ComputerUseError.stateUnavailable(
                "Background routed pointer interaction could not clear target-only synthetic focus."
            )
        }
        return result
    }

    static func dragTargeted(
        from start: CGPoint,
        to end: CGPoint,
        pid: pid_t,
        windowLocalStart: CGPoint,
        windowLocalEnd: CGPoint,
        windowBounds: CGRect,
        windowID: CGWindowID,
        durationMilliseconds: Int = defaultDragDurationMilliseconds,
        steps: Int = defaultDragSteps
    ) throws {
        try requireRoutedPointerCapability(SkyLightEventPoster.routedPointerCapability)

        RoutedWindowInputDispatchGate.acquire(processIdentifier: pid)
        defer {
            RoutedWindowInputDispatchGate.release(processIdentifier: pid)
        }

        try validateRoutedPointerTarget(
            locations: [
                (start, windowLocalStart),
                (end, windowLocalEnd),
            ],
            windowBounds: windowBounds,
            windowID: windowID,
            pid: pid
        )

        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.stateUnavailable("Failed to create HID event source.")
        }

        let clampedSteps = max(1, min(200, steps))
        let clampedDuration = max(0, min(10_000, durationMilliseconds))
        let stepDelayMilliseconds = clampedSteps > 1 ? clampedDuration / clampedSteps : clampedDuration
        let eventGroupID = makeRoutedMouseEventGroupID()

        try withSyntheticTargetFocusIfNeeded(windowID: windowID, pid: pid, enabled: true) {
            try postRoutedMouseEventSteps(
                routedLeftButtonConditioningPlan(),
                button: .left,
                targetPoint: start,
                targetWindowLocalPoint: windowLocalStart,
                source: source,
                pid: pid,
                windowID: windowID,
                eventGroupID: eventGroupID
            )

            let down = try mouseEvent(
                type: .leftMouseDown,
                source: source,
                point: start,
                button: .left,
                clickState: 1
            )
            try postTargetedDragEvent(
                down,
                pid: pid,
                windowLocalPoint: windowLocalStart,
                windowID: windowID,
                eventGroupID: eventGroupID
            )
            Thread.sleep(forTimeInterval: 0.016)

            for step in 1...clampedSteps {
                let progress = CGFloat(step) / CGFloat(clampedSteps)
                let point = interpolatedPoint(from: start, to: end, progress: progress)
                let windowLocalPoint = interpolatedPoint(
                    from: windowLocalStart,
                    to: windowLocalEnd,
                    progress: progress
                )
                let dragged = try mouseEvent(
                    type: .leftMouseDragged,
                    source: source,
                    point: point,
                    button: .left,
                    clickState: 1
                )
                try postTargetedDragEvent(
                    dragged,
                    pid: pid,
                    windowLocalPoint: windowLocalPoint,
                    windowID: windowID,
                    eventGroupID: eventGroupID
                )
                if stepDelayMilliseconds > 0 {
                    Thread.sleep(forTimeInterval: Double(stepDelayMilliseconds) / 1_000)
                }
            }

            let up = try mouseEvent(
                type: .leftMouseUp,
                source: source,
                point: end,
                button: .left,
                clickState: 1
            )
            try postTargetedDragEvent(
                up,
                pid: pid,
                windowLocalPoint: windowLocalEnd,
                windowID: windowID,
                eventGroupID: eventGroupID
            )
        }
    }

    static func scrollTargeted(
        at point: CGPoint,
        windowLocalPoint: CGPoint,
        windowBounds: CGRect,
        windowID: CGWindowID,
        pid: pid_t,
        deltaX: Int32,
        deltaY: Int32,
        movementObserver: ScrollMovementObserver?
    ) throws -> ScrollDispatchResult {
        try requireRoutedScrollCapability(SkyLightEventPoster.routedScrollCapability)

        RoutedWindowInputDispatchGate.acquire(processIdentifier: pid)
        defer {
            RoutedWindowInputDispatchGate.release(processIdentifier: pid)
        }

        try validateRoutedPointerTarget(
            locations: [(point, windowLocalPoint)],
            windowBounds: windowBounds,
            windowID: windowID,
            pid: pid
        )
        try validateRoutedScrollWindowBounds(
            expected: windowBounds,
            windowID: windowID,
            pid: pid
        )

        guard let source = CGEventSource(stateID: .hidSystemState),
              let primer = CGEvent(
                  mouseEventSource: source,
                  mouseType: .mouseMoved,
                  mouseCursorPosition: point,
                  mouseButton: .left
              )
        else {
            throw ComputerUseError.stateUnavailable("Failed to create scroll target primer event.")
        }

        try stampScrollPrimer(
            primer,
            pid: pid,
            windowLocalPoint: windowLocalPoint,
            windowID: windowID,
            eventGroupID: makeRoutedMouseEventGroupID()
        )
        primer.postToPid(pid)
        Thread.sleep(forTimeInterval: 0.012)

        let pixel = try scrollWheelEvent(
            at: point,
            deltaX: deltaX,
            deltaY: deltaY,
            unit: .pixel,
            source: source
        )
        try stampScrollWheel(
            pixel,
            pid: pid,
            windowLocalPoint: windowLocalPoint,
            windowID: windowID
        )
        pixel.postToPid(pid)

        let pixelAssessment = waitForScrollObservation(
            movementObserver,
            deltaX: deltaX,
            deltaY: deltaY,
            timeout: 0.100
        )
        guard pixelAssessment.effect == .noEffect else {
            return ScrollDispatchResult(
                effect: pixelAssessment.effect,
                route: .pixel,
                deliveredUnit: "pixel",
                approximate: false,
                boundary: pixelAssessment.boundary
            )
        }

        guard let lineDelta = lineCompatibilityDelta(
            deltaX: deltaX,
            deltaY: deltaY,
            assessment: pixelAssessment
        ) else {
            return ScrollDispatchResult(
                effect: .noEffect,
                route: .pixel,
                deliveredUnit: "pixel",
                approximate: false,
                boundary: pixelAssessment.boundary
            )
        }

        var finalAssessment = pixelAssessment
        for attempt in 1...3 {
            let line = try scrollWheelEvent(
                at: point,
                deltaX: lineDelta.x,
                deltaY: lineDelta.y,
                unit: .line,
                source: source
            )
            try stampScrollWheel(
                line,
                pid: pid,
                windowLocalPoint: windowLocalPoint,
                windowID: windowID
            )
            line.postToPid(pid)
            finalAssessment = waitForScrollObservation(
                movementObserver,
                deltaX: deltaX,
                deltaY: deltaY,
                timeout: attempt < 3 ? 0.030 : 0.100
            )
            if finalAssessment.effect != .noEffect {
                break
            }
        }

        return ScrollDispatchResult(
            effect: finalAssessment.effect,
            route: .lineCompat,
            deliveredUnit: "line",
            approximate: true,
            boundary: finalAssessment.boundary
        )
    }

    private static func validateRoutedScrollWindowBounds(
        expected: CGRect,
        windowID: CGWindowID,
        pid: pid_t
    ) throws {
        let tolerance: CGFloat = 1
        guard let current = SnapshotWindowRecord.current(windowID: windowID),
              current.pid == pid,
              current.isOnScreen,
              abs(current.bounds.minX - expected.minX) <= tolerance,
              abs(current.bounds.minY - expected.minY) <= tolerance,
              abs(current.bounds.width - expected.width) <= tolerance,
              abs(current.bounds.height - expected.height) <= tolerance
        else {
            throw ComputerUseError.stateUnavailable(
                "The scroll target window moved, resized, became off-screen, or changed owner before dispatch. Run `get_app_state` again."
            )
        }
    }

    private static func waitForScrollObservation(
        _ observer: ScrollMovementObserver?,
        deltaX: Int32,
        deltaY: Int32,
        timeout: TimeInterval
    ) -> ScrollObservationAssessment {
        guard let observer else {
            Thread.sleep(forTimeInterval: timeout)
            return ScrollObservationAssessment(
                effect: .unverifiable,
                axisEffects: Dictionary(
                    uniqueKeysWithValues: requestedScrollAxes(deltaX: deltaX, deltaY: deltaY)
                        .map { ($0.0, ScrollAxisEffect.unavailable) }
                ),
                boundary: nil
            )
        }

        let deadline = Date().addingTimeInterval(timeout)
        var assessment = observer.assess(deltaX: deltaX, deltaY: deltaY)
        while assessment.effect != .confirmed, Date() < deadline {
            Thread.sleep(forTimeInterval: min(0.010, max(0, deadline.timeIntervalSinceNow)))
            assessment = observer.assess(deltaX: deltaX, deltaY: deltaY)
        }
        return assessment
    }

    @discardableResult
    static func typeText(
        _ text: String,
        pid: pid_t,
        windowID: CGWindowID? = nil,
        batchUnicodePayload: Bool = false,
        delayMilliseconds: Int = defaultTypeTextDelayMilliseconds,
        gateAlreadyHeld: Bool = false
    ) throws -> TextSynthesisReport {
        try typeText(
            text,
            destination: .process(pid: pid, windowID: windowID),
            batchUnicodePayload: batchUnicodePayload,
            delayMilliseconds: delayMilliseconds,
            gateAlreadyHeld: gateAlreadyHeld
        )
    }

    @discardableResult
    static func typeTextGlobal(
        _ text: String,
        delayMilliseconds: Int = defaultTypeTextDelayMilliseconds
    ) throws -> TextSynthesisReport {
        try typeText(
            text,
            destination: .globalHID,
            batchUnicodePayload: false,
            delayMilliseconds: delayMilliseconds,
            gateAlreadyHeld: true
        )
    }

    private static func typeText(
        _ text: String,
        destination: TextSynthesisDestination,
        batchUnicodePayload: Bool,
        delayMilliseconds: Int,
        gateAlreadyHeld: Bool
    ) throws -> TextSynthesisReport {
        guard (0...maximumTypeTextDelayMilliseconds).contains(delayMilliseconds) else {
            throw ComputerUseError.invalidArguments(
                "type_text delay_ms must be between 0 and \(maximumTypeTextDelayMilliseconds)."
            )
        }

        let assessment = typeTextSynthesisAssessment(
            text: text,
            delayMilliseconds: delayMilliseconds
        )
        guard assessment.isAllowed else {
            throw ComputerUseError.invalidArguments(
                "type_text character synthesis would exceed its bounded execution budget; retry with at most \(assessment.maximumSafeGraphemes) grapheme(s) at delay_ms \(delayMilliseconds)."
            )
        }
        let graphemePayloads = try keyboardUnicodePayloads(for: text)
        let payloads: [(units: [UniChar], graphemes: Int)]
        if batchUnicodePayload {
            payloads = coalescedUnicodePayloads(
                from: graphemePayloads,
                maximumUTF16Count: maximumUnicodePayloadUTF16Count
            )
        } else {
            payloads = graphemePayloads.map { ($0, 1) }
        }

        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.stateUnavailable("Failed to create HID event source.")
        }
        if case .process(let pid, let windowID?) = destination {
            try requireRoutedKeyboardCapability(
                SkyLightEventPoster.routedKeyboardCapability
            )
            try validateRoutedKeyboardTarget(windowID: windowID, pid: pid)
        }

        let gatedPID: pid_t?
        if case .process(let pid, _) = destination, !gateAlreadyHeld {
            gatedPID = pid
            try RoutedWindowInputDispatchGate.acquireCancellable(
                processIdentifier: pid
            )
        } else {
            gatedPID = nil
        }
        defer {
            if let gatedPID {
                RoutedWindowInputDispatchGate.release(
                    processIdentifier: gatedPID
                )
            }
        }

        var dispatchedGraphemes = 0
        var mutationMayHaveOccurred = false
        let usesImmediateRoutedPair: Bool
        if case .process(_, .some) = destination {
            // The proven exact-window SkyLight route requires the Unicode
            // key-down/up pair to be posted as one uninterrupted pair. This
            // preserves JTWingman's working secure-field route; the pair is
            // paced after key-up instead of between its two events.
            usesImmediateRoutedPair = true
        } else {
            usesImmediateRoutedPair = false
        }
        let synthesisDeadline = ProcessInfo.processInfo.systemUptime
            + TimeInterval(
                typeTextSynthesisBudgetMilliseconds
                    - typeTextVerificationReserveMilliseconds
            ) / 1_000
        for (payloadIndex, plannedPayload) in payloads.enumerated() {
            do {
                var payload = plannedPayload.units
                try checkTypeTextContinuation(deadline: synthesisDeadline)
                guard let down = CGEvent(
                    keyboardEventSource: source,
                    virtualKey: 0,
                    keyDown: true
                ),
                    let up = CGEvent(
                        keyboardEventSource: source,
                        virtualKey: 0,
                        keyDown: false
                    )
                else {
                    throw ComputerUseError.stateUnavailable(
                        "Failed to create keyboard event."
                    )
                }

                down.flags = []
                up.flags = []
                payload.withUnsafeMutableBufferPointer { buffer in
                    guard let baseAddress = buffer.baseAddress else {
                        return
                    }

                    down.keyboardSetUnicodeString(
                        stringLength: buffer.count,
                        unicodeString: baseAddress
                    )
                    up.keyboardSetUnicodeString(
                        stringLength: buffer.count,
                        unicodeString: baseAddress
                    )
                }

                try postTypeTextEvent(down, destination: destination)
                mutationMayHaveOccurred = true
                if !usesImmediateRoutedPair {
                    Thread.sleep(
                        forTimeInterval: TimeInterval(
                            typeTextKeyDownGapMilliseconds
                        ) / 1_000
                    )
                }

                try postTypeTextEvent(up, destination: destination)
                dispatchedGraphemes += plannedPayload.graphemes
                // Always release the synthetic key before observing cancellation
                // or the deadline so an interrupted transaction cannot strand a
                // key-down state in the target process.
                if payloadIndex < payloads.index(before: payloads.endIndex) {
                    try checkTypeTextContinuation(deadline: synthesisDeadline)
                    try interruptibleTypeTextSleep(
                        milliseconds: delayMilliseconds
                            + (usesImmediateRoutedPair
                                ? typeTextKeyDownGapMilliseconds
                                : 0),
                        deadline: synthesisDeadline
                    )
                }
            } catch {
                throw TextSynthesisDispatchError(
                    dispatchedGraphemes: dispatchedGraphemes,
                    mutationMayHaveOccurred: mutationMayHaveOccurred,
                    underlyingDescription: (error as? LocalizedError)?
                        .errorDescription ?? String(describing: error)
                )
            }
        }
        return TextSynthesisReport(
            dispatchedGraphemes: dispatchedGraphemes
        )
    }

    private static func postTypeTextEvent(
        _ event: CGEvent,
        destination: TextSynthesisDestination
    ) throws {
        switch destination {
        case .process(let pid, let windowID?):
            try postRoutedKeyboardEvent(
                event,
                pid: pid,
                windowID: windowID
            )
        case .process(let pid, nil):
            postKeyboardEventToPid(
                event,
                pid: pid,
                attachAuthMessage: true
            )
        case .globalHID:
            event.post(tap: .cghidEventTap)
        }
    }

    static func keyboardUnicodePayload(for character: Character) -> [UniChar] {
        Array(String(character).utf16)
    }

    static func physicalUSKeyboardKeys(for text: String) throws -> [PhysicalTextKey] {
        // The physical keys of printable US characters. Tab and Return are excluded: synthesized
        // controls remain commands under this tool's safety contract.
        try text.map { character in
            guard character.unicodeScalars.count == 1,
                  let scalar = character.unicodeScalars.first,
                  (0x20...0x7E).contains(scalar.value)
            else {
                throw ComputerUseError.invalidArguments(
                    "Screen Sharing physical type_text supports printable ASCII characters only."
                )
            }
            let value = Character(String(scalar))
            let (base, shifted): (String, Bool)
            if (0x41...0x5A).contains(scalar.value) {
                base = String(value).lowercased()
                shifted = true
            } else {
                switch value {
                case "_": (base, shifted) = ("-", true)
                case "+": (base, shifted) = ("=", true)
                case "{": (base, shifted) = ("[", true)
                case "}": (base, shifted) = ("]", true)
                case "|": (base, shifted) = ("\\", true)
                case ":": (base, shifted) = (";", true)
                case "\"": (base, shifted) = ("'", true)
                case "<": (base, shifted) = (",", true)
                case ">": (base, shifted) = (".", true)
                case "?": (base, shifted) = ("/", true)
                case "~": (base, shifted) = ("`", true)
                case "!": (base, shifted) = ("1", true)
                case "@": (base, shifted) = ("2", true)
                case "#": (base, shifted) = ("3", true)
                case "$": (base, shifted) = ("4", true)
                case "%": (base, shifted) = ("5", true)
                case "^": (base, shifted) = ("6", true)
                case "&": (base, shifted) = ("7", true)
                case "*": (base, shifted) = ("8", true)
                case "(": (base, shifted) = ("9", true)
                case ")": (base, shifted) = ("0", true)
                case " ": (base, shifted) = ("space", false)
                default: (base, shifted) = (String(value).lowercased(), false)
                }
            }
            let parsed = try KeyPressParser.parse(base)
            return PhysicalTextKey(
                keyCode: parsed.keyCode,
                usesShift: shifted
            )
        }
    }

    @discardableResult
    static func typeTextPhysicalUSKeyboardGlobal(
        _ text: String,
        delayMilliseconds: Int = defaultTypeTextDelayMilliseconds
    ) throws -> TextSynthesisReport {
        guard (0...maximumTypeTextDelayMilliseconds).contains(delayMilliseconds) else {
            throw ComputerUseError.invalidArguments(
                "type_text delay_ms must be between 0 and \(maximumTypeTextDelayMilliseconds)."
            )
        }
        let keys = try physicalUSKeyboardKeys(for: text)
        let assessment = physicalTypeTextSynthesisAssessment(
            requestedCharacters: keys.count,
            delayMilliseconds: delayMilliseconds
        )
        guard assessment.isAllowed else {
            throw ComputerUseError.invalidArguments(
                "Screen Sharing physical type_text would exceed its bounded execution budget; retry with at most \(assessment.maximumSafeGraphemes) character(s) at delay_ms \(delayMilliseconds)."
            )
        }

        let shiftCode = try KeyPressParser.parse("shift").keyCode
        // The transition sequence, with a NULL source: Shift-down, key-down/up,
        // Shift-up. The complete payload is validated above, then each
        // character's native event group is created immediately before posting
        // it.
        func events(for key: PhysicalTextKey) throws -> [CGEvent] {
            var transitions: [(CGKeyCode, Bool)] = []
            if key.usesShift {
                transitions.append((shiftCode, true))
            }
            transitions.append((key.keyCode, true))
            transitions.append((key.keyCode, false))
            if key.usesShift {
                transitions.append((shiftCode, false))
            }
            return try transitions.map { keyCode, keyDown in
                guard let event = CGEvent(
                    keyboardEventSource: nil,
                    virtualKey: keyCode,
                    keyDown: keyDown
                ) else {
                    throw ComputerUseError.stateUnavailable(
                        "Failed to create a physical Screen Sharing keyboard event."
                    )
                }
                return event
            }
        }

        var dispatchedCharacters = 0
        var mutationMayHaveOccurred = false
        let deadline = ProcessInfo.processInfo.systemUptime
            + TimeInterval(
                typeTextSynthesisBudgetMilliseconds
                    - typeTextVerificationReserveMilliseconds
            ) / 1_000
        for (index, key) in keys.enumerated() {
            do {
                try checkTypeTextContinuation(deadline: deadline)
                for event in try events(for: key) {
                    event.post(tap: .cghidEventTap)
                    mutationMayHaveOccurred = true
                    Thread.sleep(
                        forTimeInterval: TimeInterval(
                            typeTextKeyDownGapMilliseconds
                        ) / 1_000
                    )
                }
                dispatchedCharacters += 1
                if index < keys.index(before: keys.endIndex),
                   delayMilliseconds > typeTextKeyDownGapMilliseconds
                {
                    try interruptibleTypeTextSleep(
                        milliseconds: delayMilliseconds
                            - typeTextKeyDownGapMilliseconds,
                        deadline: deadline
                    )
                }
            } catch {
                throw TextSynthesisDispatchError(
                    dispatchedGraphemes: dispatchedCharacters,
                    mutationMayHaveOccurred: mutationMayHaveOccurred,
                    underlyingDescription: (error as? LocalizedError)?
                        .errorDescription ?? String(describing: error)
                )
            }
        }
        return TextSynthesisReport(dispatchedGraphemes: dispatchedCharacters)
    }

    static func physicalTypeTextSynthesisAssessment(
        requestedCharacters: Int,
        delayMilliseconds: Int
    ) -> TextSynthesisAssessment {
        let perCharacter = 4 * typeTextKeyDownGapMilliseconds
            + max(0, delayMilliseconds - typeTextKeyDownGapMilliseconds)
        let available = max(
            0,
            typeTextSynthesisBudgetMilliseconds
                - typeTextVerificationReserveMilliseconds
                - typeTextSchedulingMarginMilliseconds
        )
        let maximumSafe = perCharacter == 0
            ? Int.max
            : available / perCharacter
        let estimate = requestedCharacters.multipliedReportingOverflow(
            by: perCharacter
        )
        let totalEstimate = estimate.partialValue.addingReportingOverflow(
            typeTextVerificationReserveMilliseconds
        )
        return TextSynthesisAssessment(
            requestedGraphemes: requestedCharacters,
            estimatedMilliseconds: estimate.overflow
                || totalEstimate.overflow
                ? Int.max
                : totalEstimate.partialValue,
            maximumSafeGraphemes: maximumSafe
        )
    }

    static func keyboardUnicodePayloads(
        for text: String,
        maxUTF16Count: Int = maximumUnicodePayloadUTF16Count
    ) throws -> [[UniChar]] {
        precondition(maxUTF16Count >= 2)
        guard !text.isEmpty else {
            return []
        }

        var payloads: [[UniChar]] = []

        for character in text {
            let characterPayload = keyboardUnicodePayload(for: character)
            guard !containsUnicodeCommand(characterPayload) else {
                throw ComputerUseError.invalidArguments(
                    "type_text cannot safely synthesize control characters because an application may interpret them as commands. Use a semantic text API for literal control characters."
                )
            }

            guard characterPayload.count <= maxUTF16Count else {
                throw ComputerUseError.invalidArguments(
                    "type_text contains a single grapheme larger than the safe Unicode event payload."
                )
            }
            payloads.append(characterPayload)
        }
        return payloads
    }

    private static func coalescedUnicodePayloads(
        from graphemePayloads: [[UniChar]],
        maximumUTF16Count: Int
    ) -> [(units: [UniChar], graphemes: Int)] {
        var result: [(units: [UniChar], graphemes: Int)] = []
        var units: [UniChar] = []
        var graphemes = 0
        units.reserveCapacity(maximumUTF16Count)

        for payload in graphemePayloads {
            if !units.isEmpty,
               units.count + payload.count > maximumUTF16Count
            {
                result.append((units, graphemes))
                units = []
                units.reserveCapacity(maximumUTF16Count)
                graphemes = 0
            }
            units.append(contentsOf: payload)
            graphemes += 1
        }
        if !units.isEmpty {
            result.append((units, graphemes))
        }
        return result
    }

    static func typeTextSynthesisAssessment(
        text: String,
        delayMilliseconds: Int
    ) -> TextSynthesisAssessment {
        let perGrapheme = typeTextKeyDownGapMilliseconds
            + delayMilliseconds
        let available = max(
            0,
            typeTextSynthesisBudgetMilliseconds
                - typeTextVerificationReserveMilliseconds
                - typeTextSchedulingMarginMilliseconds
        )
        let maximumSafe = perGrapheme == 0
            ? Int.max
            : available / perGrapheme
        let requested = text.count
        let synthesisEstimate = requested.multipliedReportingOverflow(
            by: perGrapheme
        )
        let totalEstimate = synthesisEstimate.partialValue
            .addingReportingOverflow(
                typeTextVerificationReserveMilliseconds
            )
        return TextSynthesisAssessment(
            requestedGraphemes: requested,
            estimatedMilliseconds: synthesisEstimate.overflow
                || totalEstimate.overflow
                ? Int.max
                : totalEstimate.partialValue,
            maximumSafeGraphemes: maximumSafe
        )
    }

    private static func containsUnicodeCommand(_ payload: [UniChar]) -> Bool {
        payload.contains { unit in
            unit <= 0x001F || (0x007F...0x009F).contains(unit)
        }
    }

    private static func checkTypeTextContinuation(
        deadline: TimeInterval
    ) throws {
        if Task.isCancelled {
            throw CancellationError()
        }
        guard ProcessInfo.processInfo.systemUptime < deadline else {
            throw ComputerUseError.stateUnavailable(
                "type_text exceeded its bounded synthesis deadline."
            )
        }
    }

    private static func interruptibleTypeTextSleep(
        milliseconds: Int,
        deadline: TimeInterval
    ) throws {
        var remaining = milliseconds
        while remaining > 0 {
            try checkTypeTextContinuation(deadline: deadline)
            let slice = min(remaining, 5)
            Thread.sleep(
                forTimeInterval: TimeInterval(slice) / 1_000
            )
            remaining -= slice
        }
    }

    static func pressKey(_ specification: String, pid: pid_t) throws {
        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.stateUnavailable("Failed to create HID event source.")
        }
        let (down, up) = try keyboardEvents(
            specification: specification,
            source: source
        )

        postKeyboardEventToPid(down, pid: pid, attachAuthMessage: true)
        Thread.sleep(forTimeInterval: 0.008)
        postKeyboardEventToPid(up, pid: pid, attachAuthMessage: true)
    }

    static func pressKeyRouted(
        _ specification: String,
        pid: pid_t,
        windowID: CGWindowID
    ) throws {
        try Task.checkCancellation()
        try requireRoutedKeyboardCapability(
            SkyLightEventPoster.routedKeyboardCapability
        )
        try validateRoutedKeyboardTarget(windowID: windowID, pid: pid)

        guard let source = CGEventSource(stateID: .hidSystemState) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to create routed keyboard HID event source."
            )
        }
        let (down, up) = try keyboardEvents(
            specification: specification,
            source: source
        )

        try postRoutedKeyboardEvent(down, pid: pid, windowID: windowID)
        Thread.sleep(forTimeInterval: 0.008)
        try postRoutedKeyboardEvent(up, pid: pid, windowID: windowID)
    }

    private static func keyboardEvents(
        specification: String,
        source: CGEventSource
    ) throws -> (down: CGEvent, up: CGEvent) {
        let parsed = try KeyPressParser.parse(specification)
        let flags = parsed.modifiers.reduce(
            into: CGEventFlags()
        ) { partialResult, modifier in
            partialResult.insert(modifier.flag)
        }
        guard let down = CGEvent(
            keyboardEventSource: source,
            virtualKey: parsed.keyCode,
            keyDown: true
        ),
              let up = CGEvent(
                  keyboardEventSource: source,
                  virtualKey: parsed.keyCode,
                  keyDown: false
              )
        else {
            throw ComputerUseError.stateUnavailable(
                "Failed to create keyboard event."
            )
        }
        down.flags = flags
        up.flags = flags
        return (down, up)
    }

    private static func validateRoutedKeyboardTarget(
        windowID: CGWindowID,
        pid: pid_t
    ) throws {
        guard windowID != 0 else {
            throw ComputerUseError.invalidArguments(
                "Background routed keyboard interaction requires a nonzero window ID."
            )
        }
        let windowInfo = CGWindowListCopyWindowInfo(
            [.optionIncludingWindow],
            windowID
        ) as? [[String: Any]] ?? []
        guard routedKeyboardWindowMatchesTarget(
            windowInfo: windowInfo,
            windowID: windowID,
            pid: pid
        ) else {
            throw ComputerUseError.stateUnavailable(
                "The keyboard target window is stale, off-screen, or no longer owned by the target app."
            )
        }
    }

    private static func postRoutedKeyboardEvent(
        _ event: CGEvent,
        pid: pid_t,
        windowID: CGWindowID
    ) throws {
        for (field, value) in routedKeyboardRoutingFields(
            pid: pid,
            windowID: windowID
        ) {
            guard SkyLightEventPoster.setIntegerField(
                event,
                field: field,
                value: value
            ) else {
                throw ComputerUseError.stateUnavailable(
                    "Failed to stamp routed keyboard field \(field)."
                )
            }
        }
        guard SkyLightEventPoster.postToPid(
            pid,
            event: event,
            attachAuthMessage: true
        ) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to post routed keyboard event through the window-routed event channel."
            )
        }
    }

    static func scrollWheelEvent(
        at point: CGPoint,
        deltaX: Int32,
        deltaY: Int32,
        unit: CGScrollEventUnit,
        source: CGEventSource? = nil
    ) throws -> CGEvent {
        guard let event = CGEvent(
            scrollWheelEvent2Source: source,
            units: unit,
            wheelCount: 2,
            wheel1: invertedScrollDelta(deltaY),
            wheel2: invertedScrollDelta(deltaX),
            wheel3: 0
        ) else {
            throw ComputerUseError.stateUnavailable("Failed to create scroll event.")
        }

        event.location = point
        return event
    }

    private static func invertedScrollDelta(_ delta: Int32) -> Int32 {
        // CoreGraphics stores each wheel component as Int32, so -Int32.min is not representable.
        delta == Int32.min ? Int32.max : -delta
    }

    private static func mouseEvent(
        type: CGEventType,
        source: CGEventSource,
        point: CGPoint,
        button: CGMouseButton,
        clickState: Int64
    ) throws -> CGEvent {
        guard let event = CGEvent(
            mouseEventSource: source,
            mouseType: type,
            mouseCursorPosition: point,
            mouseButton: button
        ) else {
            throw ComputerUseError.stateUnavailable("Failed to create mouse event \(type.rawValue).")
        }

        event.setIntegerValueField(.mouseEventClickState, value: clickState)
        return event
    }

    private static func postTargetedDragEvent(
        _ event: CGEvent,
        pid: pid_t,
        windowLocalPoint: CGPoint,
        windowID: CGWindowID,
        eventGroupID: Int64
    ) throws {
        let windowIDValue = Int64(windowID)
        let fields: [(UInt32, Int64)] = [
            (RoutedMouseEventField.clickState, 1),
            (RoutedMouseEventField.buttonNumber, MouseButtonKind.left.buttonNumber),
            (RoutedMouseEventField.subtype, 3),
            (RoutedWindowEventField.targetPID, Int64(pid)),
            (RoutedWindowEventField.windowNumber, windowIDValue),
            (RoutedMouseEventField.eventGroupID, eventGroupID),
            (RoutedMouseEventField.windowUnderPointer, windowIDValue),
            (RoutedMouseEventField.handlingWindowUnderPointer, windowIDValue),
        ]
        for (field, value) in fields {
            guard SkyLightEventPoster.setIntegerField(event, field: field, value: value) else {
                throw ComputerUseError.stateUnavailable(
                    "Failed to stamp targeted drag field \(field)."
                )
            }
        }
        guard SkyLightEventPoster.setWindowLocation(event, windowLocalPoint) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to stamp targeted drag window-local location."
            )
        }
        guard SkyLightEventPoster.postToPid(pid, event: event, attachAuthMessage: false) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to post targeted drag through the window-routed event channel."
            )
        }
    }

    private static func stampScrollPrimer(
        _ event: CGEvent,
        pid: pid_t,
        windowLocalPoint: CGPoint,
        windowID: CGWindowID,
        eventGroupID: Int64
    ) throws {
        for (field, value) in scrollPrimerRoutingFields(
            pid: pid,
            windowID: windowID,
            eventGroupID: eventGroupID
        ) {
            guard SkyLightEventPoster.setIntegerField(event, field: field, value: value) else {
                throw ComputerUseError.stateUnavailable(
                    "Failed to stamp scroll primer field \(field)."
                )
            }
        }
        guard SkyLightEventPoster.setWindowLocation(event, windowLocalPoint) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to stamp scroll primer window-local location."
            )
        }
    }

    private static func stampScrollWheel(
        _ event: CGEvent,
        pid: pid_t,
        windowLocalPoint: CGPoint,
        windowID: CGWindowID
    ) throws {
        for (field, value) in scrollWheelRoutingFields(pid: pid, windowID: windowID) {
            guard SkyLightEventPoster.setIntegerField(event, field: field, value: value) else {
                throw ComputerUseError.stateUnavailable(
                    "Failed to stamp scroll wheel field \(field)."
                )
            }
        }
        guard SkyLightEventPoster.setWindowLocation(event, windowLocalPoint) else {
            throw ComputerUseError.stateUnavailable(
                "Failed to stamp scroll wheel window-local location."
            )
        }
    }

    private static func postKeyboardEventToPid(
        _ event: CGEvent,
        pid: pid_t,
        attachAuthMessage: Bool
    ) {
        let postedViaSkyLight = SkyLightEventPoster.postToPid(
            pid,
            event: event,
            attachAuthMessage: attachAuthMessage
        )
        if !postedViaSkyLight {
            event.postToPid(pid)
        }
    }

    private static func interpolatedPoint(from start: CGPoint, to end: CGPoint, progress: CGFloat) -> CGPoint {
        CGPoint(
            x: start.x + ((end.x - start.x) * progress),
            y: start.y + ((end.y - start.y) * progress)
        )
    }

    private static func makeMouseEventGroupID() -> Int64 {
        let nanoseconds = Date().timeIntervalSinceReferenceDate * 1_000_000_000
        return Int64(nanoseconds.truncatingRemainder(dividingBy: Double(Int32.max)))
    }

    private static func makeRoutedMouseEventGroupID() -> Int64 {
        Int64(DispatchTime.now().uptimeNanoseconds % 1_000_000_000)
    }

}
