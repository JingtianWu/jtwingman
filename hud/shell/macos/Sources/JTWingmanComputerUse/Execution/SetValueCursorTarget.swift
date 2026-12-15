import ApplicationServices
import CoreGraphics

func preferredSetValueVisualCursorTarget(
    record: ElementRecord,
    snapshot: AppSnapshot,
    requestedValue: String,
    screenMappings: [VisualCursorScreenMapping]
) -> VisualCursorTarget? {
    guard
        let localPoint = preferredSetValueCursorLocalPoint(
            record: record,
            snapshot: snapshot,
            requestedValue: requestedValue
        ),
        let windowBounds = snapshot.windowBounds
    else {
        return nil
    }

    return makeVisualCursorTarget(
        at: windowPointToGlobalPoint(localPoint, windowBounds: windowBounds),
        targetWindowID: snapshot.targetWindowID,
        targetWindowLayer: snapshot.targetWindowLayer,
        screenMappings: screenMappings
    )
}

func preferredSetValueCursorLocalPoint(
    record: ElementRecord,
    snapshot: AppSnapshot,
    requestedValue: String
) -> CGPoint? {
    let role = accessibilityRole(for: record)

    if role == kAXSliderRole as String,
       let point = preferredSliderSetValueCursorLocalPoint(
            record: record,
            requestedValue: requestedValue
        )
    {
        return point
    }

    if role == kAXPopUpButtonRole as String,
       let frame = preferredPopupSetValueCursorLocalFrame(record: record, snapshot: snapshot)
    {
        return center(of: frame)
    }

    return record.localFrame.map(center)
}

func setValueSliderCursorLocalPoint(
    frame: CGRect,
    value: Double,
    minValue: Double,
    maxValue: Double,
    orientation: String?
) -> CGPoint? {
    guard
        isPositiveFiniteRect(frame),
        value.isFinite,
        minValue.isFinite,
        maxValue.isFinite,
        minValue != maxValue
    else {
        return nil
    }

    let ratio = min(max((value - minValue) / (maxValue - minValue), 0), 1)
    if orientation == kAXVerticalOrientationValue as String {
        return CGPoint(x: frame.midX, y: frame.maxY - (frame.height * ratio))
    }

    return CGPoint(x: frame.minX + (frame.width * ratio), y: frame.midY)
}

private func preferredSliderSetValueCursorLocalPoint(
    record: ElementRecord,
    requestedValue: String
) -> CGPoint? {
    guard
        let frame = record.localFrame,
        let value = finiteDouble(from: requestedValue),
        let minValue = numericAccessibilityValue(for: record, attribute: kAXMinValueAttribute as String),
        let maxValue = numericAccessibilityValue(for: record, attribute: kAXMaxValueAttribute as String)
    else {
        return record.localFrame.map(center)
    }

    let orientation = record.element.flatMap {
        stringValue(of: $0, attribute: kAXOrientationAttribute as String)
    }

    return setValueSliderCursorLocalPoint(
        frame: frame,
        value: value,
        minValue: minValue,
        maxValue: maxValue,
        orientation: orientation
    ) ?? center(of: frame)
}

private func preferredPopupSetValueCursorLocalFrame(
    record: ElementRecord,
    snapshot: AppSnapshot
) -> CGRect? {
    if let frame = record.localFrame, isVisibleSetValueControlFrame(frame, in: snapshot) {
        return frame
    }

    if let candidate = visiblePopupCandidate(for: record, snapshot: snapshot) {
        return candidate.localFrame
    }

    if let ancestorFrame = visibleAncestorFrame(for: record, snapshot: snapshot) {
        return ancestorFrame
    }

    return record.localFrame
}

private func visiblePopupCandidate(
    for record: ElementRecord,
    snapshot: AppSnapshot
) -> ElementRecord? {
    let candidates = snapshot.elements.values.filter { candidate in
        candidate.index != record.index
            && accessibilityRole(for: candidate) == kAXPopUpButtonRole as String
            && candidate.localFrame.map { isVisibleSetValueControlFrame($0, in: snapshot) } == true
    }
    guard !candidates.isEmpty else {
        return nil
    }

    let recordValue = accessibilityStringValue(for: record)
    let matchingValue = candidates.filter {
        guard let recordValue, let candidateValue = accessibilityStringValue(for: $0) else {
            return false
        }

        return candidateValue.caseInsensitiveCompare(recordValue) == .orderedSame
    }
    let eligible = matchingValue.isEmpty ? candidates : matchingValue
    let referencePoint = record.localFrame.map(center)

    return eligible.min { lhs, rhs in
        popupCandidateSortKey(lhs, referencePoint: referencePoint)
            < popupCandidateSortKey(rhs, referencePoint: referencePoint)
    }
}

private func popupCandidateSortKey(
    _ record: ElementRecord,
    referencePoint: CGPoint?
) -> PopupCandidateSortKey {
    guard let frame = record.localFrame else {
        return PopupCandidateSortKey(verticalDistance: .greatestFiniteMagnitude, distance: .greatestFiniteMagnitude, area: 0)
    }

    let candidateCenter = center(of: frame)
    let verticalDistance = referencePoint.map { abs(candidateCenter.y - $0.y) } ?? 0
    let distance = referencePoint.map {
        hypot(candidateCenter.x - $0.x, candidateCenter.y - $0.y)
    } ?? 0

    return PopupCandidateSortKey(
        verticalDistance: verticalDistance,
        distance: distance,
        area: frame.width * frame.height
    )
}

private struct PopupCandidateSortKey: Comparable {
    let verticalDistance: CGFloat
    let distance: CGFloat
    let area: CGFloat

    static func < (lhs: PopupCandidateSortKey, rhs: PopupCandidateSortKey) -> Bool {
        if lhs.verticalDistance != rhs.verticalDistance {
            return lhs.verticalDistance < rhs.verticalDistance
        }
        if lhs.distance != rhs.distance {
            return lhs.distance < rhs.distance
        }
        return lhs.area > rhs.area
    }
}

private func visibleAncestorFrame(for record: ElementRecord, snapshot: AppSnapshot) -> CGRect? {
    guard let element = record.element else {
        return nil
    }

    var current = element
    for _ in 0..<8 {
        guard let parent = copyElement(current, attribute: kAXParentAttribute as String) else {
            return nil
        }

        if let frame = resolveLocalFrame(of: parent, windowBounds: snapshot.windowBounds),
           isVisibleSetValueControlFrame(frame, in: snapshot)
        {
            return frame
        }

        current = parent
    }

    return nil
}

private func accessibilityRole(for record: ElementRecord) -> String? {
    if let element = record.element,
       let role = stringValue(of: element, attribute: kAXRoleAttribute as String)
    {
        return role
    }

    return record.role
}

private func accessibilityStringValue(for record: ElementRecord) -> String? {
    if let element = record.element,
       let value = stringValue(of: element, attribute: kAXValueAttribute as String)
    {
        return value
    }

    return record.value
}

private func numericAccessibilityValue(for record: ElementRecord, attribute: String) -> Double? {
    guard let element = record.element,
          let value = attributeValue(of: element, attribute: attribute)
    else {
        return nil
    }

    if CFGetTypeID(value) == CFNumberGetTypeID(),
       let number = value as? NSNumber
    {
        let double = number.doubleValue
        return double.isFinite ? double : nil
    }

    return nil
}

private func finiteDouble(from value: String?) -> Double? {
    guard let value else {
        return nil
    }

    let double = Double(value.trimmingCharacters(in: .whitespacesAndNewlines))
    return double?.isFinite == true ? double : nil
}

private func isVisibleSetValueControlFrame(_ frame: CGRect, in snapshot: AppSnapshot) -> Bool {
    isPositiveFiniteRect(frame)
        && frame.width >= 4
        && frame.height >= 4
        && intersectsWindow(frame, in: snapshot)
}

private func intersectsWindow(_ frame: CGRect, in snapshot: AppSnapshot) -> Bool {
    guard let windowBounds = snapshot.windowBounds else {
        return true
    }

    return frame.intersects(CGRect(origin: .zero, size: windowBounds.size))
}

private func isPositiveFiniteRect(_ frame: CGRect) -> Bool {
    !frame.isNull
        && !frame.isEmpty
        && frame.minX.isFinite
        && frame.minY.isFinite
        && frame.width.isFinite
        && frame.height.isFinite
        && frame.width > 0
        && frame.height > 0
}

private func center(of frame: CGRect) -> CGPoint {
    CGPoint(x: frame.midX, y: frame.midY)
}
