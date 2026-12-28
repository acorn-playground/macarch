//! RISC OS SWI names, for the assembler and disassembler (the OS's own and
//! the Wimp's; others show as numbers).

#[rustfmt::skip]
const OS: [&str; 94] = [
    "WriteC", "WriteS", "Write0", "NewLine", "ReadC", "CLI", "Byte", "Word", "File", "Args", "BGet", "BPut", "GBPB",
    "Find", "ReadLine", "Control", "GetEnv", "Exit", "SetEnv", "IntOn", "IntOff", "CallBack", "EnterOS", "BreakPt",
    "BreakCtrl", "UnusedSWI", "UpdateMEMC", "SetCallBack", "Mouse", "Heap", "Module", "Claim", "Release",
    "ReadUnsigned", "GenerateEvent", "ReadVarVal", "SetVarVal", "GSInit", "GSRead", "GSTrans", "BinaryToDecimal",
    "FSControl", "ChangeDynamicArea", "GenerateError", "ReadEscapeState", "EvaluateExpression", "SpriteOp",
    "ReadPalette", "ServiceCall", "ReadVduVariables", "ReadPoint", "UpCall", "CallAVector", "ReadModeVariable",
    "RemoveCursors", "RestoreCursors", "SWINumberToString", "SWINumberFromString", "ValidateAddress", "CallAfter",
    "CallEvery", "RemoveTickerEvent", "InstallKeyHandler", "CheckModeValid", "ChangeEnvironment",
    "ClaimScreenMemory", "ReadMonotonicTime", "SubstituteArgs", "PrettyPrint", "Plot", "WriteN", "AddToVector",
    "WriteEnv", "ReadArgs", "ReadRAMFsLimits", "ClaimDeviceVector", "ReleaseDeviceVector", "DelinkApplication",
    "RelinkApplication", "HeapSort", "ExitAndDie", "ReadMemMapInfo", "ReadMemMapEntries", "SetMemMapEntries",
    "AddCallBack", "ReadDefaultHandler", "SetECFOrigin", "SerialOp", "ReadSysInfo", "Confirm", "ChangedBox", "CRC",
    "ReadDynamicArea", "PrintChar",
];

#[rustfmt::skip]
const WIMP: [&str; 52] = [
    "Initialise", "CreateWindow", "CreateIcon", "DeleteWindow", "DeleteIcon", "OpenWindow", "CloseWindow", "Poll",
    "RedrawWindow", "UpdateWindow", "GetRectangle", "GetWindowState", "GetWindowInfo", "SetIconState",
    "GetIconState", "GetPointerInfo", "DragBox", "ForceRedraw", "SetCaretPosition", "GetCaretPosition",
    "CreateMenu", "DecodeMenu", "WhichIcon", "SetExtent", "SetPointerShape", "OpenTemplate", "CloseTemplate",
    "LoadTemplate", "ProcessKey", "CloseDown", "StartTask", "ReportError", "GetWindowOutline", "PollIdle",
    "PlotIcon", "SetMode", "SetPalette", "ReadPalette", "SetColour", "SendMessage", "CreateSubMenu", "SpriteOp",
    "BaseOfSprites", "BlockCopy", "SlotSize", "ReadPixTrans", "ClaimFreeMemory", "CommandWindow", "TextColour",
    "TransferBlock", "ReadSysInfo", "SetFontColours",
];

const WIMP_BASE: u32 = 0x400C0;
/// Set for a SWI that returns its errors ("X" before its name).
const X: u32 = 0x20000;
const WRITE_I: u32 = 0x100;

/// Every name and its number (OS_ and Wimp_, and OS_WriteI), without X.
fn all() -> impl Iterator<Item = (&'static str, &'static str, u32)> {
    let os = OS.iter().enumerate().map(|(i, n)| ("OS_", *n, i as u32));
    let wimp = WIMP.iter().enumerate().map(|(i, n)| ("Wimp_", *n, WIMP_BASE + i as u32));
    os.chain(wimp).chain([("OS_", "WriteI", WRITE_I)])
}

fn find(name: &str, same: fn(&str, &str) -> bool) -> Option<u32> {
    let is = |name: &str, prefix: &str, n: &str| {
        name.split_at_checked(prefix.len()).is_some_and(|(p, rest)| same(p, prefix) && same(rest, n))
    };
    let plain = name.get(1..).filter(|_| same(&name[..1], "X"));
    all().find_map(|(prefix, n, number)| {
        if is(name, prefix, n) {
            Some(number)
        } else {
            plain.filter(|p| is(p, prefix, n)).map(|_| number | X)
        }
    })
}

/// A SWI's number from its name (in any case).
pub fn number(name: &str) -> Option<u32> {
    find(name, str::eq_ignore_ascii_case)
}

/// A SWI's number from its name, just as it's spelt.
pub fn number_of_exact(name: &str) -> Option<u32> {
    find(name, |a, b| a == b)
}

/// "OS_WriteC", "XWimp_Poll", "OS_WriteI+'A'", or None when unknown.
pub fn name(swi: u32) -> Option<String> {
    let x = if swi & X != 0 { "X" } else { "" };
    let n = swi & !X & 0xFF_FFFF;
    if let Some(name) = OS.get(n as usize) {
        return Some(format!("{x}OS_{name}"));
    }
    if (WRITE_I..WRITE_I + 0x100).contains(&n) {
        let c = (n - WRITE_I) as u8;
        return Some(match c {
            32..127 => format!("{x}OS_WriteI+'{}'", c as char),
            _ => format!("{x}OS_WriteI+&{c:02X}"),
        });
    }
    WIMP.get(n.checked_sub(WIMP_BASE)? as usize).map(|name| format!("{x}Wimp_{name}"))
}
