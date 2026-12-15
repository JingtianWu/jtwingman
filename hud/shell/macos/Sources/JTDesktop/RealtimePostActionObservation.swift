import Foundation

typealias RealtimeDurationSleep = @Sendable (Duration) async throws -> Void

let realtimePostActionObservationGracePeriod: Duration = .milliseconds(500)
