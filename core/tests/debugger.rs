//! The debugger looks on only while something needs it to. (What it does
//! is in ArchimedesCoreTests.)

mod common;

use common::machines::synthetic;

#[test]
fn it_only_looks_on_when_needed() {
    let mut m = synthetic();
    assert!(!m.debug(|d, _, _| d.is_watching()));
    m.debug(|d, _, bus| d.set_tracing(100, &bus.memc));
    assert!(m.debug(|d, _, _| d.is_watching()));
    m.debug(|d, _, bus| d.set_tracing(0, &bus.memc));
    assert!(!m.debug(|d, _, _| d.is_watching()));
}
