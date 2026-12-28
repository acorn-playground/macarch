extension Machine {
    /// The text on the screen now: characters drawn in the ROM's system font.
    public var screenText: [String] { core.ask("screenText").value.strings }

    /// What's at a pixel of the current frame: the video memory address
    /// (physical, as video DMA reads it) and the colour number there, or
    /// "border". For the debugger's screen inspection.
    public func screenAddress(x: Int, y: Int) -> String { core.ask("screenAddress", x, y).value.string }
}
