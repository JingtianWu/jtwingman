import Foundation

/// Where a caption goes: at the bottom centre of the free area, narrower, on one line or higher
/// where JT's own panels or drawing are in the way.
struct CaptionPlace: Equatable {
    /// The most a caption may take; it sits at the bottom centre of it.
    let frame: CGRect
    let lines: Int

    static let widest: CGFloat = 640
    private static let narrowest: CGFloat = 240
    /// Kept free around a caption; what the page draws is known only to half a step.
    private static let gap: CGFloat = HudDrawnAreas.step / 2

    /// Nil where there is no room beside what JT shows.
    static func find(in area: CGRect, avoiding taken: [CGRect]) -> CaptionPlace? {
        // One wide line at the bottom is better than two lines further up, and either is better than
        // a caption far off the middle.
        let choices: [(lines: Int, least: CGFloat, climbs: Bool, aside: CGFloat)] = [
            (2, 340, false, 120), (1, 480, false, 120), (2, 340, true, 120), (1, narrowest, true, .infinity),
        ]
        for (lines, least, climbs, aside) in choices {
            let height = CaptionStyle.height(lines: lines)
            var lifts: [CGFloat] = [24, 16, 8]
            if climbs { lifts += stride(from: 32, through: max(32, area.height - height - 8), by: 8) }
            for lift in lifts where lift + height <= area.height {
                let band = CGRect(x: area.minX, y: area.minY + lift, width: area.width, height: height)
                if let span = span(in: band, avoiding: taken, atLeast: least),
                   abs((span.lowerBound + span.upperBound) / 2 - area.midX) <= aside
                {
                    return CaptionPlace(
                        frame: CGRect(x: span.lowerBound, y: band.minY, width: span.upperBound - span.lowerBound, height: height),
                        lines: lines)
                }
            }
        }
        return nil
    }

    /// The widest part of a band with nothing in it, no wider than a caption and as central as it
    /// can be.
    private static func span(in band: CGRect, avoiding taken: [CGRect], atLeast least: CGFloat) -> ClosedRange<CGFloat>? {
        var free: [ClosedRange<CGFloat>] = []
        var x = band.minX
        let near = band.insetBy(dx: 0, dy: -gap)
        for block in taken.filter({ $0.intersects(near) }).sorted(by: { $0.minX < $1.minX }) {
            if block.minX > x { free.append(x...block.minX) }
            x = max(x, block.maxX)
        }
        if x < band.maxX { free.append(x...band.maxX) }
        let spans = free.compactMap { gapped -> ClosedRange<CGFloat>? in
            let low = gapped.lowerBound + gap, high = gapped.upperBound - gap
            guard high - low >= least else { return nil }
            let width = min(widest, high - low)
            let start = min(max(band.midX - width / 2, low), high - width)
            return start...(start + width)
        }
        return spans.min { abs(($0.lowerBound + $0.upperBound) / 2 - band.midX) < abs(($1.lowerBound + $1.upperBound) / 2 - band.midX) }
    }
}
