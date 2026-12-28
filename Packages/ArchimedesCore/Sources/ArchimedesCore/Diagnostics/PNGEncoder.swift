#if canImport(Compression)
import Compression
#endif
import CArc
import Foundation

/// Minimal PNG writer (8-bit RGB) so captures work without UI frameworks.
public enum PNGEncoder {
    public static func encode(_ frame: VideoFrame, scaleX: Int = 1, scaleY: Int = 1) -> Data {
        arc_png(frame.pixels, frame.width, frame.height, scaleX, scaleY).takeData()
    }
}
