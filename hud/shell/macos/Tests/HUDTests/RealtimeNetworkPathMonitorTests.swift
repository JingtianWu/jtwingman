import Network
import XCTest
@testable import HUD

final class RealtimeNetworkPathMonitorTests: XCTestCase {
    func testAPathThatRequiresAConnectionIsNotReportedAsUnusable() {
        XCTAssertEqual(
            [NWPath.Status.satisfied, .requiresConnection, .unsatisfied].map(RealtimeNetworkPathStatus.init),
            [.satisfied, .requiresConnection, .unsatisfied])
    }
}
