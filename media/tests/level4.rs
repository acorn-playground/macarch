//! Acorn's Level 4 File Server, set up from the user's Release 3 disc
//! (discimages/release3/Level 4.adf, not in the repository). That it then
//! serves a client is the machine's test.

mod common;

use arc_media::adfs;
use arc_media::hard_disc::HardDiscGeometry;
use arc_media::level4;
use arc_media::model::CmosSetting;
use std::collections::HashSet;

#[test]
fn reads_the_level_4_disc() {
    let Some(path) = common::local("discimages/release3/Level 4.adf") else { return };
    let disc = std::fs::read(path).unwrap();
    assert!(level4::is_level4_disc(&disc));
    let items = level4::server_items(&disc).unwrap();
    let paths: HashSet<_> = items.iter().map(|i| i.path.join(".")).collect();
    assert!(paths.contains("!Server.!RunImage"));
    assert!(paths.contains("!System.Modules.ABCLib"));
    assert!(paths.contains("!Boot"));
    let image = adfs::build(HardDiscGeometry::st506(615, 4), "FileServer", &items, &[], 2).unwrap();
    assert_eq!(image[0x1FD], 2);
    assert!(level4::is_level4_disc(&image)); // the server's disc reads back
}

#[test]
fn cmos_settings() {
    assert_eq!(CmosSetting::BOOT.physical(), 0x50);
    assert_eq!(CmosSetting::rma_size(1).physical(), 210);
    assert_eq!(CmosSetting::new(239, 0xFF, 0).physical(), 63);
    assert_eq!(level4::cmos_settings(4096).last(), Some(&CmosSetting::rma_size(32)));
    assert_eq!(level4::cmos_settings(1024).last(), Some(&CmosSetting::rma_size(128)));
}
