import CoreGraphics
import Foundation
import Testing
@testable import HUD

struct VoiceShortcutMonitorTests {
    private let bindings = VoiceShortcutBindings.standard

    @Test func pushToTalkSubmitsOnReleaseAndIgnoresOtherModifiers() {
        var state = VoiceShortcutMonitor.State()

        #expect(state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        ) == [.pushToTalkDown])
        #expect(state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(
            flags: [.maskShift, .maskControl, .maskAlternate],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(
            flags: [
                .maskShift, .maskControl, .maskAlternate, .maskCommand,
            ],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(
            flags: [.maskShift, .maskCommand],
            bindings: bindings
        ) == [.pushToTalkUp])
    }

    @Test func fnDuringPushToTalkAbortsThenInterruptsUntilAllUp() {
        var state = VoiceShortcutMonitor.State()
        _ = state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        )

        #expect(state.reduce(
            flags: [
                .maskShift, .maskControl, .maskAlternate, .maskSecondaryFn,
            ],
            bindings: bindings
        ) == [.pushToTalkAbort, .interrupt])
        #expect(state.reduce(
            flags: [.maskControl],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(
            flags: [],
            bindings: bindings
        ).isEmpty)

        #expect(state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        ) == [.pushToTalkDown])
    }

    @Test func controlFnInterruptsWithoutStartingPushToTalk() {
        var state = VoiceShortcutMonitor.State()

        #expect(state.reduce(
            flags: [.maskControl, .maskSecondaryFn],
            bindings: bindings
        ) == [.interrupt])
        #expect(state.reduce(
            flags: [.maskControl, .maskSecondaryFn],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(flags: [], bindings: bindings).isEmpty)
    }

    @Test func tapInterruptionAbortsHeldStateAndRequiresARelease() {
        var state = VoiceShortcutMonitor.State()
        _ = state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        )
        #expect(state.resetAfterTapInterruption() == [.pushToTalkAbort])
        #expect(state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(
            flags: [],
            bindings: bindings
        ).isEmpty)
        #expect(state.reduce(
            flags: [.maskControl, .maskAlternate],
            bindings: bindings
        ) == [.pushToTalkDown])
    }

    @Test func oneThousandShortcutSequencesNeverDuplicateOrStick() {
        var state = VoiceShortcutMonitor.State()

        for index in 0..<1_000 {
            #expect(state.reduce(
                flags: [.maskControl, .maskAlternate],
                bindings: bindings
            ) == [.pushToTalkDown])
            #expect(state.reduce(
                flags: [.maskControl, .maskAlternate],
                bindings: bindings
            ).isEmpty)

            if index.isMultiple(of: 3) {
                #expect(state.reduce(
                    flags: [
                        .maskShift, .maskControl, .maskAlternate, .maskCommand,
                    ],
                    bindings: bindings
                ).isEmpty)
                #expect(state.reduce(
                    flags: [.maskShift, .maskCommand],
                    bindings: bindings
                ) == [.pushToTalkUp])
            } else if index.isMultiple(of: 5) {
                #expect(state.reduce(
                    flags: [
                        .maskShift, .maskControl, .maskAlternate,
                        .maskSecondaryFn,
                    ],
                    bindings: bindings
                ) == [.pushToTalkAbort, .interrupt])
                #expect(state.reduce(
                    flags: [],
                    bindings: bindings
                ).isEmpty)
            } else {
                #expect(state.reduce(
                    flags: [],
                    bindings: bindings
                ) == [.pushToTalkUp])
            }
        }
    }
}
