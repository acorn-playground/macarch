//! The calls that need no object: discs' files, ROMs, archives, BASIC, the
//! machine models, and whatever else works from bytes and paths.

use crate::wire::{
    Blob, Configuration, Fault, Json, Maybe, Samples, WireFrame, WireHostFile, WireItem, WireRom, items_in, items_out,
};
use crate::{Answer, Args, answer, done, maybe, unknown};
use arc_core::configuration;
use arc_core::debug::{basic_expression::BasicExpression, basic_memory::BasicValue, flag_text};
use arc_core::econet::mandelbrot_network as network;
use arc_core::keyboard;
use arc_core::noise;
use arc_core::snapshot;
use arc_media::adfs::{self, Entry, FloppyFormat, HostFile, NameParts};
use arc_media::classics::{Disc, Game, requested_disc};
use arc_media::econet_frame::EconetFrame;
use arc_media::error::Error;
use arc_media::expr::Expression;
use arc_media::hard_disc::HardDiscGeometry;
use arc_media::mandelbrot::{self, Message};
use arc_media::model::{CmosSetting, CpuType, MachineModel, MonitorType};
use arc_media::rom::RomImage;
use arc_media::{basic, date, floppy, gzip, hfe, jfd, level4, rom_importer, sha256, swi, system_apps, zip, zlib};
use serde::Serialize;

pub fn call(name: &str, args: Args) -> Answer {
    let (part, name) = name.split_once('.').unwrap_or(("", name));
    match part {
        "adfs" => adfs_call(name, args),
        "basic" => basic_call(name, args),
        "bytes" => bytes_call(name, args),
        "configuration" => configuration_call(name, args),
        "level4" => level4_call(name, args),
        "mandelbrot" => mandelbrot_call(name, args),
        "names" => names_call(name, args),
        "rom" => rom_call(name, args),
        "traffic" => crate::network::traffic_call(name, args),
        _ => unknown(name),
    }
}

type Path = Vec<String>;
type Items = Vec<WireItem>;

fn adfs_call(name: &str, args: Args) -> Answer {
    match name {
        // Making and changing hard discs.
        "format" => {
            let (path, geometry, name, system): (String, HardDiscGeometry, String, Maybe<f64>) = args.get()?;
            adfs::create_formatted_image(&path, geometry, &name, system.0).map_err(Fault::from)?;
            done()
        }
        "withSystem" => {
            let (items, date): (Items, f64) = args.get()?;
            let (items, directories) = adfs::with_system(items_in(items), date);
            answer((items_out(items), directories))
        }
        "systemApplications" => {
            let (date,): (f64,) = args.get()?;
            let (items, directories) = system_apps::items(date);
            answer((items_out(items), directories))
        }
        "layout" => {
            let (geometry, name, id): (HardDiscGeometry, String, u16) = args.get()?;
            answer(Blob(adfs::layout(geometry, &name, id)))
        }
        "create" => {
            let (path, g, name, items, directories, boot): (String, HardDiscGeometry, String, Items, Vec<Path>, u8) =
                args.get()?;
            adfs::create(&path, g, &name, &items_in(items), &directories, boot).map_err(Fault::from)?;
            done()
        }
        "build" => {
            let (g, name, items, directories, boot): (HardDiscGeometry, String, Items, Vec<Path>, u8) = args.get()?;
            answer(Blob(adfs::build(g, &name, &items_in(items), &directories, boot)?))
        }
        "itemsFrom" => {
            let (path,): (String,) = args.get()?;
            answer(items_out(adfs::items_from(&path)?))
        }
        "itemsFromZip" => {
            let (bytes,): (Blob,) = args.get()?;
            answer(items_out(adfs::items_from_zip(&bytes.0)?))
        }
        "itemsFromFolder" => {
            let (path,): (String,) = args.get()?;
            answer(items_out(adfs::items_from_folder(&path)?))
        }
        "plan" | "add" => {
            let (path, items, compact): (String, Items, bool) = args.get()?;
            let change = if name == "plan" { adfs::plan } else { adfs::add };
            answer(change(&path, &items_in(items), compact)?)
        }
        "usage" => {
            let (path,): (String,) = args.get()?;
            answer(adfs::usage(&path)?)
        }
        "resize" => {
            let (path, geometry, compact): (String, HardDiscGeometry, bool) = args.get()?;
            answer(adfs::resize(&path, geometry, compact)?)
        }
        "contents" => {
            let (path,): (String,) = args.get()?;
            let c = adfs::contents(&path)?;
            answer((c.name, items_out(c.files), c.directories))
        }
        "copy" => {
            let (from, to, geometry): (String, String, HardDiscGeometry) = args.get()?;
            adfs::copy(&from, &to, geometry).map_err(Fault::from)?;
            done()
        }
        // Reading discs.
        "read" => {
            let (bytes,): (Blob,) = args.get()?;
            let c = adfs::read_disc(&bytes.0)?;
            answer((items_out(c.items), c.directories))
        }
        "readFile" => {
            let (path,): (String,) = args.get()?;
            let c = adfs::read_disc_file(&path)?;
            answer((items_out(c.items), c.directories))
        }
        "inspect" => {
            let (bytes,): (Blob,) = args.get()?;
            answer(adfs::inspect(&bytes.0))
        }
        "inspectFile" => {
            let (path,): (String,) = args.get()?;
            answer(adfs::inspect_file(&path)?)
        }
        "blank" => {
            let (format, name): (FloppyFormat, String) = args.get()?;
            answer(Blob(adfs::blank_floppy(format, &name)))
        }
        // Files to and from the host.
        "hostFile" => {
            let (path,): (String,) = args.get()?;
            maybe(HostFile::read(&path)?.map(WireHostFile::from))
        }
        "nameParts" => {
            let (name,): (String,) = args.get()?;
            let NameParts { name, file_type, addresses } = NameParts::parse(&name);
            #[derive(Serialize)]
            struct Parts {
                name: String,
                r#type: Option<u16>,
                load: Option<u32>,
                exec: Option<u32>,
            }
            let (load, exec) = addresses.unzip();
            answer(Parts { name, r#type: file_type, load, exec })
        }
        "riscOSName" => {
            let (name,): (String,) = args.get()?;
            answer(adfs::risc_os_name(&name))
        }
        "macName" => {
            let (entry,): (Entry,) = args.get()?;
            answer(adfs::mac_name(&entry))
        }
        "isValidDiscName" => {
            let (name,): (String,) = args.get()?;
            answer(adfs::is_valid_disc_name(&name))
        }
        "isValidName" => {
            let (name,): (String,) = args.get()?;
            answer(adfs::is_valid_name(&name))
        }
        "checksum" => {
            let (bytes,): (Blob,) = args.get()?;
            answer(adfs::checksum(&bytes.0))
        }
        "directoryCheckByte" => {
            let (bytes,): (Blob,) = args.get()?;
            answer(adfs::directory_check_byte(&bytes.0))
        }
        "stamp" => {
            let (file_type, date): (u16, f64) = args.get()?;
            answer(date::stamp(file_type, date))
        }
        "date" => {
            let (load, exec): (u32, u32) = args.get()?;
            answer(date::from_stamp(load, exec))
        }
        _ => unknown(name),
    }
}

fn basic_call(name: &str, args: Args) -> Answer {
    let text = |args: Args| args.get::<(String,)>().map(|a| a.0);
    let bytes = |args: Args| args.get::<(Blob,)>().map(|a| a.0.0);
    match name {
        "isProgram" => answer(basic::is_program(&bytes(args)?)),
        "list" => {
            let (program, padded): (Blob, bool) = args.get()?;
            answer(basic::list(&program.0, padded))
        }
        "listLine" => answer(basic::list_line(&bytes(args)?)),
        "tokenise" => answer(Blob(basic::tokenise(&text(args)?).map_err(Error::from)?)),
        "lineNumbers" => answer(basic::line_numbers(&text(args)?).map_err(Error::from)?),
        "valueText" => {
            let (value,): (BasicValue,) = args.get()?;
            answer(value.to_string())
        }
        "checkExpression" => {
            BasicExpression::parse(&text(args)?)?;
            done()
        }
        "checkDebugExpression" => {
            Expression::parse(&text(args)?)?;
            done()
        }
        _ => unknown(name),
    }
}

/// Archives, digests and formats, from bytes.
fn bytes_call(name: &str, args: Args) -> Answer {
    let bytes = |args: Args| args.get::<(Blob,)>().map(|a| a.0.0);
    match name {
        "sha256" => answer(sha256::hex(&bytes(args)?)),
        "gunzip" => {
            let (bytes, limit): (Blob, usize) = args.get()?;
            maybe(gzip::inflate(&bytes.0, limit).map(Blob))
        }
        "inflate" => {
            let (bytes, expected): (Blob, usize) = args.get()?;
            maybe(zlib::inflate_raw(&bytes.0, expected).map(Blob))
        }
        "compress" => {
            let (bytes, level): (Blob, u32) = args.get()?;
            answer(Blob(zlib::compress(&bytes.0, level)))
        }
        "isZip" => answer(zip::is_zip(&bytes(args)?)),
        "zip" => {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Member {
                path: String,
                data: Blob,
                is_directory: bool,
                load: Option<u32>,
                exec: Option<u32>,
                attributes: Option<u32>,
                modified: f64,
            }
            let member = |m: zip::Member| Member {
                path: m.path,
                data: Blob(m.data),
                is_directory: m.is_directory,
                load: m.load,
                exec: m.exec,
                attributes: m.attributes,
                modified: m.modified,
            };
            answer(zip::read(&bytes(args)?)?.into_iter().map(member).collect::<Vec<_>>())
        }
        "detect" => answer(floppy::detect(&bytes(args)?)),
        "jfd" => {
            let i = jfd::info(&bytes(args)?)?;
            answer((i.title, i.tracks, i.formatted_tracks, i.sectors, i.has_delta_data))
        }
        "hfe" => {
            let i = hfe::info(&bytes(args)?)?;
            answer((i.tracks, i.sides, i.bit_rate, i.encoding, i.formatted_tracks, i.sectors, i.crc_errors))
        }
        "driveSounds" => {
            let (folder,): (String,) = args.get()?;
            let samples = |s: &noise::DriveSounds| s.samples().iter().cloned().map(Samples).collect::<Vec<_>>();
            maybe(noise::DriveSounds::load(folder.as_ref()).map(|s| (s.rate, samples(&s))))
        }
        "wav" => maybe(noise::decode_wav(&bytes(args)?).map(|(rate, samples)| (rate, Samples(samples)))),
        "snapshotHeader" => answer(Json(snapshot::header(&bytes(args)?)?)),
        _ => unknown(name),
    }
}

fn configuration_call(name: &str, args: Args) -> Answer {
    match name {
        "load" => {
            let (path,): (String,) = args.get()?;
            answer(Json(configuration::load_file(&path)?))
        }
        "validate" => {
            let (c,): (Configuration,) = args.get()?;
            c.0.validate()?;
            done()
        }
        "save" => {
            let (c, cmos, path, unique): (Configuration, Blob, String, String) = args.get()?;
            configuration::save_file(&c.0, &cmos.0, &path, &unique)?;
            done()
        }
        "replaceMissingArcLibre" => {
            let (path, directory): (String, String) = args.get()?;
            let replacement = |rom: &str| rom_importer::arc_libre_replacement(rom, &directory);
            answer(configuration::replace_missing_roms(&path, replacement))
        }
        "neverConfigured" => {
            let (cmos,): (Blob,) = args.get()?;
            answer(arc_core::cmos::never_configured(&cmos.0))
        }
        "models" => {
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Facts {
                name: &'static str,
                display_name: &'static str,
                has_new_io: bool,
                has_ide: bool,
                has_st506: bool,
                monitor_choices: Vec<&'static str>,
                ram_choices: &'static [usize],
                default_ram: usize,
                cpu_choices: Vec<&'static str>,
                default_cpu: &'static str,
                hard_disc_slots: usize,
                hard_disc_sector_size: usize,
                takes_econet: bool,
                memory_clock: u32,
            }
            let facts = |m: MachineModel| Facts {
                name: m.name(),
                display_name: m.display_name(),
                has_new_io: m.has_new_io(),
                has_ide: m.has_ide(),
                has_st506: m.has_st506(),
                monitor_choices: m.monitor_choices().iter().map(|c| c.name()).collect(),
                ram_choices: m.ram_choices(),
                default_ram: m.default_ram_kb(),
                cpu_choices: m.cpu_choices().iter().map(|c| c.name()).collect(),
                default_cpu: m.default_cpu().name(),
                hard_disc_slots: m.hard_disc_slots(),
                hard_disc_sector_size: m.hard_disc_sector_size(),
                takes_econet: m.takes_econet(),
                memory_clock: m.memory_clock_mhz(),
            };
            answer(MachineModel::ALL.map(facts))
        }
        "cpus" => answer(CpuType::ALL.map(|c| (c.name(), c.display_name(), c.is_arm3(), c.turbo_shift()))),
        "monitors" => answer(MonitorType::ALL.map(|m| (m.name(), m.display_name()))),
        "settings" => {
            // (The fixed ones, and the numbered ones made for 0.)
            answer((CmosSetting::BOOT, CmosSetting::file_system(0), CmosSetting::drive(0), CmosSetting::rma_size(0)))
        }
        "physical" => {
            let (setting,): (CmosSetting,) = args.get()?;
            answer(setting.physical())
        }
        "hardDiscs" => answer((HardDiscGeometry::PRESETS, HardDiscGeometry::IDE_PRESETS)),
        "inferGeometry" => {
            let (size, boot, sector_size): (i64, Maybe<Blob>, i64) = args.get()?;
            maybe(HardDiscGeometry::infer(size, boot.0.as_ref().map(|b| &b.0[..]), sector_size))
        }
        _ => unknown(name),
    }
}

fn level4_call(name: &str, args: Args) -> Answer {
    let disc = |args: Args| args.get::<(Blob,)>().map(|a| a.0.0);
    match name {
        "isLevel4" => answer(level4::is_level4_disc(&disc(args)?)),
        "requiresRISCOS3" => answer(level4::requires_risc_os_3(&disc(args)?)),
        "serverItems" => answer(items_out(level4::server_items(&disc(args)?)?)),
        "createServerDisc" => {
            let (path, geometry, disc): (String, HardDiscGeometry, Blob) = args.get()?;
            level4::create_server_disc(&path, geometry, &disc.0).map_err(Fault::from)?;
            done()
        }
        "settings" => {
            let (ram_kb,): (usize,) = args.get()?;
            answer(level4::cmos_settings(ram_kb))
        }
        _ => unknown(name),
    }
}

fn mandelbrot_call(name: &str, args: Args) -> Answer {
    let disc = |args: Args| args.get::<(Blob,)>().map(|a| a.0.0);
    match name {
        "decode" => match Message::decode(&disc(args)?) {
            Ok(message) => answer(message),
            Err(e) => Err(Fault::from_serde("mandelbrot", &e)),
        },
        "encode" => {
            let (message,): (Message,) = args.get()?;
            answer(Blob(message.encoded()))
        }
        "summary" => {
            let (message, to): (Message, Maybe<u8>) = args.get()?;
            answer(message.summary(to.0))
        }
        "fields" => {
            let (message,): (Message,) = args.get()?;
            answer(message.fields())
        }
        "standardAssign" => {
            let (tile, epoch, max_iterations): (usize, u16, u8) = args.get()?;
            answer(mandelbrot::Assign::standard(tile, epoch, max_iterations))
        }
        "ackText" => {
            let (ack,): (mandelbrot::Ack,) = args.get()?;
            answer(ack.status_text())
        }
        "bodyNames" => answer((0..=u8::MAX).filter_map(|k| Some((k, mandelbrot::body_name(k)?))).collect::<Vec<_>>()),
        "decodeErrorText" => {
            let (error,): (mandelbrot::DecodeError,) = args.get()?;
            answer(error.to_string())
        }
        // Its network.
        "texts" => answer((network::BOOT_FILE, network::GUIDE_BOOT_FILE)),
        "guestFiles" => answer(mandelbrot::guest_files().map(|f| (f.name, f.file_type, Blob(f.contents)))),
        "serverItems" => answer(items_out(network::server_items(&disc(args)?)?)),
        "fileServerDisc" => {
            let (disc, geometry): (Blob, HardDiscGeometry) = args.get()?;
            answer(Blob(network::file_server_disc(&disc.0, geometry)?))
        }
        "createFileServerDisc" => {
            let (path, geometry, disc): (String, HardDiscGeometry, Blob) = args.get()?;
            network::create_file_server_disc(&path, geometry, &disc.0).map_err(Fault::from)?;
            done()
        }
        "guideItems" => answer(items_out(network::guide_items())),
        "createGuideDisc" => {
            let (path, geometry): (String, HardDiscGeometry) = args.get()?;
            network::create_guide_disc(&path, geometry).map_err(Fault::from)?;
            done()
        }
        "guideSettings" | "workerSettings" | "coordinatorSettings" => {
            let (station,): (i64,) = args.get()?;
            answer(match name {
                "guideSettings" => network::guide_cmos_settings(station),
                "workerSettings" => network::worker_cmos_settings(station),
                _ => network::coordinator_cmos_settings(station),
            })
        }
        _ => unknown(name),
    }
}

/// What things are called.
fn names_call(name: &str, args: Args) -> Answer {
    match name {
        "keys" => answer(keyboard::KEYS.to_vec()),
        "keyFor" => {
            let (character,): (String,) = args.get()?;
            maybe(character.chars().next().and_then(keyboard::key_for_character))
        }
        "swi" => {
            let (name,): (String,) = args.get()?;
            maybe(swi::number(&name))
        }
        "swiName" => {
            let (number,): (u32,) = args.get()?;
            maybe(swi::name(number))
        }
        "fileTypes" => answer(adfs::file_types().to_vec()),
        "fileType" => {
            let (file_type,): (u16,) = args.get()?;
            answer(adfs::file_type_name(file_type))
        }
        "fileTypeNamed" => {
            let (name,): (String,) = args.get()?;
            maybe(adfs::file_type_named(&name))
        }
        "port" => {
            let (port,): (u8,) = args.get()?;
            maybe(EconetFrame::port_name(port))
        }
        "frame" => {
            let (frame,): (WireFrame,) = args.get()?;
            answer(EconetFrame::from(frame).summary())
        }
        "flags" => {
            let (psr,): (u32,) = args.get()?;
            answer(flag_text(psr))
        }
        "commandLine" => {
            let (game, risc_os_2): (Json<Game>, bool) = args.get()?;
            answer(game.0.command_line(risc_os_2))
        }
        "requestedDisc" => {
            let (text, discs): (String, Json<Vec<Disc>>) = args.get()?;
            maybe(requested_disc(&text, &discs.0))
        }
        _ => unknown(name),
    }
}

#[derive(Serialize)]
struct Known {
    title: &'static str,
    note: &'static str,
}

impl From<rom_importer::Known> for Known {
    fn from(k: rom_importer::Known) -> Self {
        Known { title: k.title, note: k.note }
    }
}

fn scan_out(scan: rom_importer::Scan) -> Answer {
    #[derive(Serialize)]
    struct Found {
        rom: WireRom,
        origin: String,
        known: Option<Known>,
    }
    let found = |f: rom_importer::Found| Found { rom: f.rom.into(), origin: f.origin, known: f.known.map(Known::from) };
    let rejected: Vec<_> = scan.rejected.into_iter().map(|r| (r.name, r.reason)).collect();
    answer((scan.found.into_iter().map(found).collect::<Vec<_>>(), rejected))
}

fn rom_call(name: &str, args: Args) -> Answer {
    match name {
        "load" => {
            let (paths,): (Vec<String>,) = args.get()?;
            answer(WireRom::from(RomImage::load(&paths)?))
        }
        "build" => {
            let (parts, sources): (Vec<Blob>, Vec<String>) = args.get()?;
            let parts: Vec<Vec<u8>> = parts.into_iter().map(|p| p.0).collect();
            answer(WireRom::from(RomImage::build(&parts, sources)?))
        }
        "scanPaths" => {
            let (paths,): (Vec<String>,) = args.get()?;
            scan_out(rom_importer::scan_paths(&paths))
        }
        "scan" => {
            let (entries,): (Vec<(String, String, Blob)>,) = args.get()?;
            let entry =
                |(name, folder, data): (String, String, Blob)| rom_importer::Entry { name, folder, data: data.0 };
            scan_out(rom_importer::scan(&entries.into_iter().map(entry).collect::<Vec<_>>()))
        }
        "entries" => {
            let (paths,): (Vec<String>,) = args.get()?;
            let g = rom_importer::Gathered::read(&paths);
            let entries: Vec<_> = g.entries.into_iter().map(|e| (e.name, e.folder, Blob(e.data))).collect();
            let rejected: Vec<_> = g.rejected.into_iter().map(|r| (r.name, r.reason)).collect();
            answer((entries, rejected))
        }
        "known" => answer(rom_importer::KNOWN.map(|k| (k.sha256, k.title, k.note))),
        "models" => {
            let (version, size): (String, usize) = args.get()?;
            answer(rom_importer::models(&version, size))
        }
        "arcLibreRelease" => {
            let (version,): (String,) = args.get()?;
            answer(rom_importer::arc_libre_release(&version))
        }
        "isSuperseded" => {
            let (version, size, others): (String, usize, Vec<(String, usize)>) = args.get()?;
            answer(rom_importer::is_superseded_arc_libre(&version, size, &others))
        }
        "whyNot" => {
            let (version, size, model): (String, usize, MachineModel) = args.get()?;
            maybe(rom_importer::why_not(&version, size, model))
        }
        "install" => {
            let (rom, directory): (WireRom, String) = args.get()?;
            answer(rom_importer::install(&rom.into(), &directory)?)
        }
        "installedPath" => {
            let (digest, directory): (String, String) = args.get()?;
            maybe(rom_importer::installed_path(&digest, &directory))
        }
        "replacement" => {
            let (path, directory): (String, String) = args.get()?;
            maybe(rom_importer::arc_libre_replacement(&path, &directory))
        }
        _ => unknown(name),
    }
}
