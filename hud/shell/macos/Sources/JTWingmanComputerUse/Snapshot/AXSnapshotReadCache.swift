import ApplicationServices
import Darwin
import Foundation

let axSnapshotReadCacheThreadKey = "com.jtwingman.AXSnapshotReadCache"

struct AXAttributeCacheKey: Hashable {
    let elementID: Int
    let attribute: String
}

enum AXCachedAttributeValue {
    case value(CFTypeRef)
    case missing
}

enum AXCachedActionsValue {
    case value([String])
    case missing
}

final class AXSnapshotReadCache {
    typealias AttributeReader = (AXUIElement, String) -> CFTypeRef?
    typealias MultipleAttributeReader = (AXUIElement, [String]) -> [CFTypeRef]?
    typealias ActionsReader = (AXUIElement) -> [String]?
    typealias SettableReader = (AXUIElement, String) -> Bool

    private let attributeReader: AttributeReader
    private let multipleAttributeReader: MultipleAttributeReader
    private let actionsReader: ActionsReader
    private let settableReader: SettableReader
    private var retainedElements: [Int: AXUIElement] = [:]
    private var attributeValues: [AXAttributeCacheKey: AXCachedAttributeValue] = [:]
    private var actions: [Int: AXCachedActionsValue] = [:]
    private var settableValues: [AXAttributeCacheKey: Bool] = [:]

    init(
        attributeReader: @escaping AttributeReader = AXSnapshotReadCache.defaultAttributeReader,
        multipleAttributeReader: @escaping MultipleAttributeReader = AXSnapshotReadCache.defaultMultipleAttributeReader,
        actionsReader: @escaping ActionsReader = AXSnapshotReadCache.defaultActionsReader,
        settableReader: @escaping SettableReader = AXSnapshotReadCache.defaultSettableReader
    ) {
        self.attributeReader = attributeReader
        self.multipleAttributeReader = multipleAttributeReader
        self.actionsReader = actionsReader
        self.settableReader = settableReader
    }

    func prefetchAttributes(of element: AXUIElement, attributes: [String]) {
        var missingAttributes: [String] = []
        var seen: Set<String> = []
        for attribute in attributes where seen.insert(attribute).inserted {
            let key = attributeKey(for: element, attribute: attribute)
            if attributeValues[key] == nil {
                missingAttributes.append(attribute)
            }
        }

        guard !missingAttributes.isEmpty,
              let values = multipleAttributeReader(element, missingAttributes),
              values.count == missingAttributes.count
        else {
            return
        }

        for (attribute, value) in zip(missingAttributes, values) {
            let key = attributeKey(for: element, attribute: attribute)
            attributeValues[key] = Self.isMissingMultipleAttributeValue(value)
                ? .missing
                : .value(value)
        }
    }

    func attributeValue(of element: AXUIElement, attribute: String) -> CFTypeRef? {
        let key = attributeKey(for: element, attribute: attribute)
        if let cached = attributeValues[key] {
            switch cached {
            case let .value(value):
                return value
            case .missing:
                return nil
            }
        }

        guard let value = attributeReader(element, attribute) else {
            attributeValues[key] = .missing
            return nil
        }

        attributeValues[key] = .value(value)
        return value
    }

    func copyActions(_ element: AXUIElement) -> [String]? {
        let key = elementID(for: element)
        if let cached = actions[key] {
            switch cached {
            case let .value(value):
                return value
            case .missing:
                return nil
            }
        }

        guard let value = actionsReader(element) else {
            actions[key] = .missing
            return nil
        }

        actions[key] = .value(value)
        return value
    }

    func isSettable(of element: AXUIElement, attribute: String) -> Bool {
        let key = attributeKey(for: element, attribute: attribute)
        if let cached = settableValues[key] {
            return cached
        }

        let value = settableReader(element, attribute)
        settableValues[key] = value
        return value
    }

    private func attributeKey(for element: AXUIElement, attribute: String) -> AXAttributeCacheKey {
        AXAttributeCacheKey(elementID: elementID(for: element), attribute: attribute)
    }

    private func elementID(for element: AXUIElement) -> Int {
        let id = Int(bitPattern: Unmanaged.passUnretained(element).toOpaque())
        retainedElements[id] = element
        return id
    }

    private static func defaultAttributeReader(element: AXUIElement, attribute: String) -> CFTypeRef? {
        var value: CFTypeRef?
        let error = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
        guard error == .success else {
            return nil
        }

        return value
    }

    private static func defaultMultipleAttributeReader(
        element: AXUIElement,
        attributes: [String]
    ) -> [CFTypeRef]? {
        var values: CFArray?
        let error = AXUIElementCopyMultipleAttributeValues(
            element,
            attributes as CFArray,
            AXCopyMultipleAttributeOptions(rawValue: 0),
            &values
        )
        guard error == .success, let values else {
            return nil
        }

        return (0..<CFArrayGetCount(values)).compactMap { index in
            guard let raw = CFArrayGetValueAtIndex(values, index) else {
                return nil
            }
            return Unmanaged<CFTypeRef>.fromOpaque(raw).takeUnretainedValue()
        }
    }

    private static func isMissingMultipleAttributeValue(_ value: CFTypeRef) -> Bool {
        if CFGetTypeID(value) == CFNullGetTypeID() {
            return true
        }

        guard CFGetTypeID(value) == AXValueGetTypeID() else {
            return false
        }

        return AXValueGetType(value as! AXValue) == .axError
    }

    private static func defaultActionsReader(element: AXUIElement) -> [String]? {
        var actions: CFArray?
        let error = AXUIElementCopyActionNames(element, &actions)
        guard error == .success else {
            return nil
        }

        return actions as? [String]
    }

    private static func defaultSettableReader(element: AXUIElement, attribute: String) -> Bool {
        var settable = DarwinBoolean(false)
        let error = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
        return error == .success && settable.boolValue
    }
}

func currentAXSnapshotReadCache() -> AXSnapshotReadCache? {
    Thread.current.threadDictionary[axSnapshotReadCacheThreadKey] as? AXSnapshotReadCache
}

func withAXSnapshotReadCache<T>(_ body: () throws -> T) rethrows -> T {
    let threadDictionary = Thread.current.threadDictionary
    let previous = threadDictionary[axSnapshotReadCacheThreadKey]
    threadDictionary[axSnapshotReadCacheThreadKey] = AXSnapshotReadCache()
    defer {
        if let previous {
            threadDictionary[axSnapshotReadCacheThreadKey] = previous
        } else {
            threadDictionary.removeObject(forKey: axSnapshotReadCacheThreadKey)
        }
    }

    return try body()
}
