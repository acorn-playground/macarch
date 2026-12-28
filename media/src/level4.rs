//! Setting up Acorn's Level 4 File Server on a machine, from the Level 4
//! floppy (Release 3 or Issue 2): a hard disc with the server's
//! applications and a boot file that starts it, and the configuration it
//! needs. MacArch includes none of Acorn's software; it copies it from the
//! disc the user has.
//!
//! From the release note and the disc's own files: !Server needs !System
//! (with ABCLib and WimpMan) seen first, RMASize configured to 1024K, and
//! exports what its `Exports` file lists (as supplied, ADFS drive 4's root).
//! Release 3 needs RISC OS 3.10 or later.

use crate::adfs::{self, Item, read_disc};
use crate::date;
use crate::error::{Error, Result};
use crate::hard_disc::HardDiscGeometry;
use crate::model::CmosSetting;

/// The applications copied to the server's disc.
const APPLICATIONS: [&str; 6] = ["!SERVER", "!SYSTEM", "!MANAGER", "!NETUTILS", "!SPOOLER", "!MERGE"];

/// The boot file: !System seen, then the server started in the desktop.
const BOOT_FILE: &str = "\
| MacArch: starts Acorn's Level 4 File Server
/ADFS::4.$.!System
Run ADFS::4.$.!Server.!Boot
Desktop /ADFS::4.$.!Server
";

/// The disc's files, if it's Level 4's.
fn level4_items(disc: &[u8]) -> Option<Vec<Item>> {
    let items = read_disc(disc).ok()?.items;
    (find(&items, "!SERVER.!RUNIMAGE").is_some() && find(&items, "!SYSTEM.!RUN").is_some()).then_some(items)
}

fn find<'a>(items: &'a [Item], path: &str) -> Option<&'a Item> {
    items.iter().find(|i| i.path.join(".").to_uppercase() == path)
}

/// Whether a floppy image holds Level 4.
pub fn is_level4_disc(disc: &[u8]) -> bool {
    level4_items(disc).is_some()
}

/// Whether the disc's server needs RISC OS 3 (Release 3's !Run says
/// so; Issue 2's loads its own Econet and NetFS modules instead).
pub fn requires_risc_os_3(disc: &[u8]) -> bool {
    let Ok(contents) = read_disc(disc) else { return false };
    let version = b"RISC OS 3.10";
    find(&contents.items, "!SERVER.!RUN").is_some_and(|run| run.data.windows(version.len()).any(|w| w == version))
}

/// The files for the server's hard disc.
pub fn server_items(disc: &[u8]) -> Result<Vec<Item>> {
    let mut items = level4_items(disc).ok_or(Error::NotLevel4)?;
    items.retain(|i| i.path.first().is_some_and(|p| APPLICATIONS.contains(&p.to_uppercase().as_str())));
    items.push(Item::typed(vec!["!Boot".to_string()], BOOT_FILE.into(), 0xFEB, date::now()));
    Ok(items)
}

/// Makes a hard disc at `path` that boots into the file server.
pub fn create_server_disc(path: &str, geometry: HardDiscGeometry, disc: &[u8]) -> Result<()> {
    adfs::create(path, geometry, "FileServer", &server_items(disc)?, &[], 2)
}

/// The configuration the server needs: ADFS drive 4 at start-up, its
/// boot file run, and 1024K of RMA. (MEMC's pages are 8K per megabyte
/// of memory, up to 32K.)
pub fn cmos_settings(ram_kb: usize) -> [CmosSetting; 4] {
    let page_kb = (ram_kb / 128).clamp(8, 32);
    [
        CmosSetting::file_system(8),
        CmosSetting::drive(4),
        CmosSetting::BOOT,
        CmosSetting::rma_size((1024 / page_kb) as u8),
    ]
}
