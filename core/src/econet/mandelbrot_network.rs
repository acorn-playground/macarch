//! The Distributed Mandelbrot demo's network (after MacBeeb's): Acorn's
//! Level 4 File Server with the demo's programs in `$.LIBRARY`, workers
//! that boot from the network into `Worker`, and a coordinator that runs
//! `Mandel`. See Examples/distributed-mandelbrot/protocol.md.

use arc_media::adfs::{self, Item};
use arc_media::hard_disc::HardDiscGeometry;
use arc_media::mandelbrot::guest_files;
use arc_media::model::CmosSetting;
use arc_media::{Result, date, level4};

/// The file server's station.
pub const FILE_SERVER: i64 = 254;

/// The library the programs go in, where every logged-on station finds them.
pub const LIBRARY: &str = "LIBRARY";

/// NetFS's network boot logs on as BOOT (it's built in: `Logon Boot`)
/// and runs `!ArmBoot` in its directory. (Not `!Boot`: a Level 4
/// disc's `$.!Boot` is the server's own.) Level 4's supplied Users
/// file has BOOT, with boot option 2 (*Run) and `BOOT` for its
/// directory.
pub const BOOT_USER: &str = "BOOT";
pub const BOOT_FILE: &str = "\
| Distributed Mandelbrot: a worker's network boot
Run Net:$.LIBRARY.Worker
";

/// Read and write for the owner (SYST), read for everyone else: Level
/// 4 refuses to open a file without it ("Insufficient access").
const PUBLIC_READ: u8 = 0x13;

const OBEY: u16 = 0xFEB;

fn item(path: &[&str], data: &[u8], file_type: u16) -> Item {
    Item::typed(path.iter().map(|p| p.to_string()).collect(), data.to_vec(), file_type, date::now())
}

/// The server's files: Level 4's from the user's disc, the programs
/// in `$.LIBRARY`, and the workers' boot file.
pub fn server_items(level4_disc: &[u8]) -> Result<Vec<Item>> {
    let mut items = level4::server_items(level4_disc)?;
    let readable = |path: &[&str], data: &[u8], file_type| Item {
        attributes: PUBLIC_READ,
        ..item(path, data, file_type)
    };
    items.extend(guest_files().iter().map(|f| readable(&[LIBRARY, &f.name], &f.contents, f.file_type)));
    items.push(readable(&[BOOT_USER, "!ArmBoot"], BOOT_FILE.as_bytes(), OBEY));
    Ok(items)
}

/// The file server's hard disc, as an image.
pub fn file_server_disc(level4_disc: &[u8], geometry: HardDiscGeometry) -> Result<Vec<u8>> {
    adfs::build(geometry, "FileServer", &server_items(level4_disc)?, &[], 2)
}

/// Makes the file server's hard disc at `path`.
pub fn create_file_server_disc(path: &str, geometry: HardDiscGeometry, level4_disc: &[u8]) -> Result<()> {
    adfs::create(path, geometry, "FileServer", &server_items(level4_disc)?, &[], 2)
}

/// The Guide's hard disc: a boot file that selects the network, logs
/// on as GUEST and leaves the teacher at a `*` prompt to type Mandel.
/// (Nothing of Acorn's on it: only MacArch's boot file.)
pub const GUIDE_BOOT_FILE: &str = "\
| Distributed Mandelbrot: the Guide
Net
Logon GUEST
Echo <22><12>
Echo Welcome to the Distributed Mandelbrot!
Echo
Echo This machine is the Guide. The other Archimedes on the network are the
Echo workers: they've started up from the file server, and they're waiting
Echo for something to do.
Echo
Echo To have them draw the Mandelbrot set together, type   Mandel   and press
Echo Return. The Guide hands out the picture a tile at a time; each worker
Echo works out its tiles and sends them back over Econet.
Echo
Echo Watch the workers' screens too. Try switching one off part way through:
Echo the others pick up its tiles. When the picture's done, press any key.
Echo
Echo To send the workers back to waiting, type   Mandel Stop
Echo
Gos
";

pub fn guide_items() -> Vec<Item> {
    vec![item(&["!Boot"], GUIDE_BOOT_FILE.as_bytes(), OBEY)]
}

/// Makes the Guide's hard disc at `path`.
pub fn create_guide_disc(path: &str, geometry: HardDiscGeometry) -> Result<()> {
    adfs::create(path, geometry, "Guide", &guide_items(), &[], 2)
}

/// The file server's station, for a machine to log on to.
fn server(station: i64) -> [CmosSetting; 2] {
    [CmosSetting::new(1, 0xFF, station.clamp(0, 255) as u8), CmosSetting::new(2, 0xFF, 0)]
}

fn net_fs(station: i64) -> Vec<CmosSetting> {
    [&[CmosSetting::file_system(5)][..], &server(station)].concat()
}

/// The Guide's configuration: boot from its hard disc (ADFS drive 4),
/// with the file server's station for its log-on.
pub fn guide_cmos_settings(file_server: i64) -> Vec<CmosSetting> {
    let adfs = [CmosSetting::file_system(8), CmosSetting::drive(4), CmosSetting::BOOT];
    [&adfs[..], &server(file_server)].concat()
}

/// A worker's configuration: NetFS at start-up (FileSystem 5), the
/// file server's station (bytes 1-2), and boot (byte 16 bit 4), so it
/// logs on and runs its boot file at power-on.
pub fn worker_cmos_settings(file_server: i64) -> Vec<CmosSetting> {
    [&net_fs(file_server)[..], &[CmosSetting::BOOT]].concat()
}

/// The coordinator's: NetFS and the file server, but no boot (the
/// network boot's for workers: it would log on as BOOT, and work).
pub fn coordinator_cmos_settings(file_server: i64) -> Vec<CmosSetting> {
    let no_boot = CmosSetting::new(CmosSetting::BOOT.byte, CmosSetting::BOOT.mask, 0);
    [&net_fs(file_server)[..], &[no_boot]].concat()
}
