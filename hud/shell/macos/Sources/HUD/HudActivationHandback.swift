import AppKit

/// After a system window JT showed for the user, such as the file picker, the app that was in front
/// becomes active again and the HUD takes the keyboard back. While that happens the HUD loses and
/// regains the keyboard, which must not count as the user leaving JT.
@MainActor
final class HudActivationHandback {
    /// Activation is being given back: leaving JT is not watched.
    private(set) var inProgress = false
    private let center: NotificationCenter
    private let activate: (NSRunningApplication) -> Bool
    private let rekey: () -> Void
    private var observer: NSObjectProtocol?

    init(
        center: NotificationCenter = .default,
        activate: @escaping (NSRunningApplication) -> Bool = { $0.activate(options: []) },
        rekey: @escaping () -> Void
    ) {
        self.center = center
        self.activate = activate
        self.rekey = rekey
    }

    /// Gives activation back to `previous`; without it, JT stays active.
    func start(previous: NSRunningApplication?) {
        guard let previous, !previous.isTerminated else { return }
        cancel()
        inProgress = true
        // The other app is reported active before JT has resigned, and a key window JT takes until
        // then is lost again. Once JT has resigned, the HUD takes the keyboard as when it opens.
        observer = center.addObserver(
            forName: NSApplication.didResignActiveNotification, object: nil, queue: nil
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.finish(rekey: true) }
        }
        if !activate(previous) {
            finish(rekey: false)
        }
    }

    /// The HUD collapsed: there is nothing to give the keyboard back to.
    func cancel() {
        removeObserver()
        inProgress = false
    }

    /// Leaving JT counts again from the next turn, after the checks the hand-back queued.
    private func finish(rekey: Bool) {
        removeObserver()
        if rekey {
            self.rekey()
        }
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                if self?.observer == nil { self?.inProgress = false }
            }
        }
    }

    private func removeObserver() {
        if let observer {
            center.removeObserver(observer)
        }
        observer = nil
    }
}
