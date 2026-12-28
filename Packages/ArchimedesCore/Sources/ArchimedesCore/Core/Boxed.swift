/// One of the core's objects held by a Swift value: shared by its copies
/// until one of them changes.
struct Boxed: @unchecked Sendable {
    private final class Box {
        let handle: OpaquePointer
        let copy: (OpaquePointer) -> OpaquePointer?
        let free: (OpaquePointer) -> Void

        init(_ handle: OpaquePointer, _ copy: @escaping (OpaquePointer) -> OpaquePointer?, _ free: @escaping (OpaquePointer) -> Void) {
            self.handle = handle
            self.copy = copy
            self.free = free
        }

        deinit { free(handle) }
    }

    private var box: Box

    init(_ handle: OpaquePointer, copy: @escaping (OpaquePointer) -> OpaquePointer?, free: @escaping (OpaquePointer) -> Void) {
        box = Box(handle, copy, free)
    }

    /// To read.
    var handle: OpaquePointer { box.handle }

    /// To change: this value's own.
    mutating func unique() -> OpaquePointer {
        if !isKnownUniquelyReferenced(&box) { box = Box(box.copy(box.handle)!, box.copy, box.free) }
        return box.handle
    }
}
