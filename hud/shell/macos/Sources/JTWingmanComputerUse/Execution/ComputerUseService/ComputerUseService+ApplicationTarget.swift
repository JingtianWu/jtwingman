import ApplicationServices
import CoreGraphics

extension ComputerUseService {
    // Retarget only the action's value copy; the cached observation and its handles stay intact.
    func actionSnapshot(
        _ cached: CachedSnapshot, elementIndex: String? = nil,
        x: Double? = nil, y: Double? = nil, useFocusedElement: Bool = false
    ) throws -> CachedSnapshot {
        guard !cached.snapshot.applicationWindows.isEmpty else { return cached }
        let element =
            try elementIndex.map { try resolveElementHandle($0, in: cached).element }
            ?? (useFocusedElement && x == nil && y == nil ? cached.snapshot.focusedElement : nil)
        let point = x.flatMap { x in y.map { CGPoint(x: x, y: $0) } }
        let snapshot = try cached.snapshot.targeting(element: element, screenshotPoint: point)
        return CachedSnapshot(
            windowKey: SnapshotWindowKey(pid: snapshot.app.pid, targetWindowID: snapshot.targetWindowID),
            snapshot: snapshot, token: cached.token, appKeys: cached.appKeys,
            handlesByIndex: cached.handlesByIndex, indexByHandle: cached.indexByHandle
        )
    }
}

extension AppSnapshot {
    func targeting(element: AXUIElement?, screenshotPoint: CGPoint?) throws -> AppSnapshot {
        let window: SnapshotWindowRecord?
        if let screenshotPoint {
            try validateApplicationCaptureWindows(
                applicationWindows, current: SnapshotWindowRecord.allWindows())
            guard let size = screenshotPixelSize, let captureBounds else {
                throw ComputerUseError.stateUnavailable(
                    "The app snapshot has no screenshot coordinate frame. Run `get_app_state` again.")
            }
            let point = try resolveScreenshotPoint(
                screenshotPoint, screenshotPixelSize: size, windowBounds: captureBounds,
                actionDescription: "App input", coordinateDescription: "Input"
            )
            window = applicationWindows.first { $0.bounds.contains(point.screenPoint) }
            guard window != nil else {
                throw ComputerUseError.invalidArguments(
                    "The screenshot point is outside the observed app windows.")
            }
        } else if let element, let id = ExactWindowAXTarget.windowID(of: element) {
            window = applicationWindows.first { $0.windowID == id }
            guard window != nil else {
                throw ComputerUseError.stateUnavailable(
                    "The element's window was not observed. Run `get_app_state` again.")
            }
        } else {
            window = nil
        }
        guard let window, window.windowID != targetWindowID, let windowBounds else { return self }
        return targeting(window: window, from: windowBounds)
    }

    func targeting(window: SnapshotWindowRecord, from bounds: CGRect) -> AppSnapshot {
        let dx = bounds.minX - window.bounds.minX
        let dy = bounds.minY - window.bounds.minY
        var snapshot = self
        snapshot.windowBounds = window.bounds
        snapshot.targetWindowID = window.windowID
        snapshot.targetWindowLayer = window.layer
        snapshot.elements = elements.mapValues { record in
            ElementRecord(
                index: record.index, identifier: record.identifier, element: record.element,
                localFrame: record.localFrame?.offsetBy(dx: dx, dy: dy),
                role: record.role, label: record.label, value: record.value, depth: record.depth,
                parentIndex: record.parentIndex, enabled: record.enabled,
                rawActions: record.rawActions, prettyActions: record.prettyActions,
                isSyntheticText: record.isSyntheticText, isValueSettable: record.isValueSettable
            )
        }
        snapshot.coordinateNodes = coordinateNodes.map { node in
            CoordinateAXNode(
                element: node.element, localFrame: node.localFrame?.offsetBy(dx: dx, dy: dy),
                parentIndex: node.parentIndex, enabled: node.enabled,
                supportsPrimaryAction: node.supportsPrimaryAction,
                childrenFullyRepresented: node.childrenFullyRepresented
            )
        }
        return snapshot
    }
}
