/// The latest entries of one of the core's logs (newest last).
public struct RingBuffer<Element> {
    public let elements: [Element]
    public let capacity: Int
    /// How many there have ever been.
    public let totalAppended: UInt64

    init(_ elements: [Element], of total: UInt64, capacity: Int) {
        self.elements = elements
        self.capacity = capacity
        totalAppended = total
    }

    public var count: Int { elements.count }

    /// The last `n` entries.
    public func last(_ n: Int) -> [Element] { Array(elements.suffix(n)) }
}
