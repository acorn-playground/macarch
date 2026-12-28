//! How things cross, where the core's own serde form isn't it: bytes as a
//! property list's data (serde makes a `Vec<u8>` an array of numbers),
//! optional arguments as an array of none or one (property lists have no
//! null), and errors, which Swift makes into its own.

use arc_core::configuration::MachineConfiguration;
use arc_core::debug::basic::LoadError;
use arc_core::debug::basic_expression::BasicExpressionError;
use arc_core::debug::reverse::ReverseError;
use arc_core::embedding::Failure;
use arc_core::machine::MachineError;
use arc_core::snapshot::SnapshotError;
use arc_media::adfs::{Block, Change, HostFile, Item};
use arc_media::econet_frame::{EconetFrame, Kind, Status};
use arc_media::error::Error;
use arc_media::expr::ExpressionError;
use arc_media::rom::RomImage;
use serde::de::{DeserializeOwned, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

/// Bytes, as a property list's data.
#[derive(Clone, Default)]
pub struct Blob(pub Vec<u8>);

impl Serialize for Blob {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl Visitor<'_> for Bytes {
            type Value = Blob;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("data")
            }
            fn visit_bytes<E>(self, v: &[u8]) -> Result<Blob, E> {
                Ok(Blob(v.to_vec()))
            }
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<Blob, E> {
                Ok(Blob(v))
            }
        }
        d.deserialize_byte_buf(Bytes)
    }
}

/// Samples, as a property list's data: four bytes each, little-endian.
pub struct Samples(pub Vec<f32>);

impl Serialize for Samples {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>())
    }
}

impl<'de> Deserialize<'de> for Samples {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let bytes = Blob::deserialize(d)?.0;
        Ok(Samples(bytes.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect()))
    }
}

/// An argument that may be left out: an array of none or one.
pub struct Maybe<T>(pub Option<T>);

impl<'de, T: DeserializeOwned> Deserialize<'de> for Maybe<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Maybe(Vec::<T>::deserialize(d)?.pop()))
    }
}

/// Something in the JSON its files use (machine configurations, whose lists
/// may have nulls in).
pub struct Json<T>(pub T);

impl<T: Serialize> Serialize for Json<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&serde_json::to_vec(&self.0).map_err(serde::ser::Error::custom)?)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Json<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let bytes = Blob::deserialize(d)?.0;
        serde_json::from_slice(&bytes).map(Json).map_err(serde::de::Error::custom)
    }
}

pub type Configuration = Json<MachineConfiguration>;

/// An error: whose it is, its name there, what it carries (a lone value is
/// "0"), and it in words.
#[derive(Serialize, Default, Debug)]
pub struct Fault {
    kind: String,
    name: String,
    text: BTreeMap<String, String>,
    numbers: BTreeMap<String, i64>,
    message: String,
}

impl Fault {
    pub fn new(kind: &str, name: &str, message: impl ToString) -> Fault {
        Fault { kind: kind.into(), name: name.into(), message: message.to_string(), ..Fault::default() }
    }

    /// Not a user's mistake.
    pub fn internal(message: String) -> Fault {
        Fault::new("internal", "", message)
    }

    pub fn with_text(mut self, key: &str, value: impl ToString) -> Fault {
        self.text.insert(key.into(), value.to_string());
        self
    }

    fn with_number(mut self, key: &str, value: i64) -> Fault {
        self.numbers.insert(key.into(), value);
        self
    }

    /// From an error's serde form: "name" or {"name": what it carries}.
    pub fn from_serde(kind: &str, error: &(impl Serialize + ToString)) -> Fault {
        let mut fault = Fault::new(kind, "", error.to_string());
        let mut carry = |key: String, value: &serde_json::Value| {
            if let Some(s) = value.as_str() {
                fault.text.insert(key, s.to_string());
            } else if let Some(n) = value.as_i64() {
                fault.numbers.insert(key, n);
            }
        };
        match serde_json::to_value(error) {
            Ok(serde_json::Value::String(name)) => fault.name = name,
            Ok(serde_json::Value::Object(o)) => {
                if let Some((name, value)) = o.into_iter().next() {
                    match &value {
                        serde_json::Value::Object(fields) => {
                            fields.iter().for_each(|(k, v)| carry(k.clone(), v));
                        }
                        serde_json::Value::Array(list) => {
                            list.iter().enumerate().for_each(|(i, v)| carry(i.to_string(), v));
                        }
                        value => carry("0".into(), value),
                    }
                    fault.name = name;
                }
            }
            _ => {}
        }
        fault
    }
}

impl From<Error> for Fault {
    fn from(e: Error) -> Fault {
        let message = e.to_string();
        let mut fault = match e {
            Error::Adfs(e) => Fault::from_serde("adfs", &e),
            Error::Media(e) => Fault::from_serde("media", &e),
            Error::HardDisc(e) => Fault::from_serde("hardDisc", &e),
            Error::Build(e) => Fault::from_serde("build", &e),
            Error::Write(e) => Fault::from_serde("write", &e),
            Error::Read(e) => Fault::from_serde("read", &e),
            Error::Rom(e) => Fault::from_serde("rom", &e),
            Error::Basic(e) => Fault::from_serde("basic", &e),
            Error::NotLevel4 => Fault::new("level4", "notLevel4", ""),
            Error::Io(_) => Fault::new("io", "", ""),
        };
        fault.message = message;
        fault
    }
}

impl From<MachineError> for Fault {
    fn from(e: MachineError) -> Fault {
        let message = e.to_string();
        let (name, why) = match e {
            MachineError::NoRom => ("noROM", String::new()),
            MachineError::Rom(s) => ("rom", s),
            MachineError::BadConfiguration(s) => ("badConfiguration", s),
            MachineError::HardDisc(s) => ("hardDisc", s),
        };
        Fault::new("machine", name, message).with_text("0", why)
    }
}

impl From<SnapshotError> for Fault {
    fn from(e: SnapshotError) -> Fault {
        let message = e.to_string();
        let fault = |name| Fault::new("snapshot", name, &message);
        match e {
            SnapshotError::NotASnapshot => fault("notASnapshot"),
            SnapshotError::UnsupportedVersion(v) => fault("unsupportedVersion").with_number("0", v as i64),
            SnapshotError::Corrupt(s) => fault("corrupt").with_text("0", s),
            SnapshotError::RomMismatch { expected, actual } => {
                fault("romMismatch").with_text("expected", expected).with_text("actual", actual)
            }
            SnapshotError::MediaMissing { drive, path, sha256 } => {
                let fault = fault("mediaMissing").with_number("drive", drive as i64).with_text("sha256", sha256);
                match path {
                    Some(path) => fault.with_text("path", path),
                    None => fault,
                }
            }
            SnapshotError::Machine(s) => fault("machine").with_text("0", s),
        }
    }
}

impl From<ReverseError> for Fault {
    fn from(e: ReverseError) -> Fault {
        match e {
            ReverseError::Snapshot(e) => e.into(),
            e => Fault::new("reverse", "noHistory", e),
        }
    }
}

impl From<ExpressionError> for Fault {
    fn from(e: ExpressionError) -> Fault {
        Fault::new("expression", "", e)
    }
}

impl From<BasicExpressionError> for Fault {
    fn from(e: BasicExpressionError) -> Fault {
        Fault::new("basicExpression", "", e)
    }
}

impl From<LoadError> for Fault {
    fn from(e: LoadError) -> Fault {
        Fault::from_serde("basicLoad", &e)
    }
}

impl From<Failure> for Fault {
    fn from(e: Failure) -> Fault {
        let message = e.to_string();
        let code = e.code() as i64;
        let (Failure::BadArgument(why)
        | Failure::Rom(why)
        | Failure::Configuration(why)
        | Failure::Media(why)
        | Failure::Snapshot(why)) = e;
        Fault::new("embedding", "", message).with_number("code", code).with_text("0", why)
    }
}

/// A file or directory for a disc.
#[derive(Serialize, Deserialize)]
pub struct WireItem {
    path: Vec<String>,
    data: Blob,
    load: u32,
    exec: u32,
    attributes: u8,
}

impl From<Item> for WireItem {
    fn from(i: Item) -> Self {
        WireItem { path: i.path, data: Blob(i.data), load: i.load, exec: i.exec, attributes: i.attributes }
    }
}

impl From<WireItem> for Item {
    fn from(i: WireItem) -> Self {
        Item { path: i.path, data: i.data.0, load: i.load, exec: i.exec, attributes: i.attributes }
    }
}

pub fn items_out(items: Vec<Item>) -> Vec<WireItem> {
    items.into_iter().map(WireItem::from).collect()
}

pub fn items_in(items: Vec<WireItem>) -> Vec<Item> {
    items.into_iter().map(Item::from).collect()
}

#[derive(Serialize, Deserialize)]
pub struct WireHostFile {
    name: String,
    load: u32,
    exec: u32,
    attributes: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<Blob>,
    children: Vec<WireHostFile>,
}

impl From<HostFile> for WireHostFile {
    fn from(f: HostFile) -> Self {
        WireHostFile {
            name: f.name,
            load: f.load,
            exec: f.exec,
            attributes: f.attributes,
            data: f.data.map(Blob),
            children: f.children.into_iter().map(WireHostFile::from).collect(),
        }
    }
}

impl From<WireHostFile> for HostFile {
    fn from(f: WireHostFile) -> Self {
        HostFile {
            name: f.name,
            load: f.load,
            exec: f.exec,
            attributes: f.attributes,
            data: f.data.map(|b| b.0),
            children: f.children.into_iter().map(HostFile::from).collect(),
        }
    }
}

/// What an edit changed: each block's address, and its bytes before and after.
#[derive(Serialize, Deserialize)]
pub struct WireChange(Vec<(i64, Blob, Blob)>);

impl From<Change> for WireChange {
    fn from(c: Change) -> Self {
        WireChange(c.blocks.into_iter().map(|b| (b.address, Blob(b.before), Blob(b.after))).collect())
    }
}

impl From<WireChange> for Change {
    fn from(c: WireChange) -> Self {
        let block = |(address, before, after): (i64, Blob, Blob)| Block { address, before: before.0, after: after.0 };
        Change { blocks: c.0.into_iter().map(block).collect() }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireRom {
    data: Blob,
    sha256: String,
    version_string: String,
    sources: Vec<String>,
    layout_note: String,
}

impl From<RomImage> for WireRom {
    fn from(r: RomImage) -> Self {
        WireRom {
            data: Blob(r.data),
            sha256: r.sha256,
            version_string: r.version_string,
            sources: r.sources,
            layout_note: r.layout_note,
        }
    }
}

impl From<WireRom> for RomImage {
    fn from(r: WireRom) -> Self {
        RomImage {
            data: r.data.0,
            sha256: r.sha256,
            version_string: r.version_string,
            sources: r.sources,
            layout_note: r.layout_note,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct WireFrame {
    id: i64,
    start: u64,
    end: u64,
    transmitter: u8,
    bytes: Blob,
    status: Status,
    kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transaction: Option<i64>,
}

impl From<&EconetFrame> for WireFrame {
    fn from(f: &EconetFrame) -> Self {
        WireFrame {
            id: f.id,
            start: f.start,
            end: f.end,
            transmitter: f.transmitter,
            bytes: Blob(f.bytes.clone()),
            status: f.status,
            kind: f.kind,
            transaction: f.transaction,
        }
    }
}

impl From<WireFrame> for EconetFrame {
    fn from(f: WireFrame) -> Self {
        EconetFrame {
            id: f.id,
            start: f.start,
            end: f.end,
            transmitter: f.transmitter,
            bytes: f.bytes.0,
            status: f.status,
            kind: f.kind,
            transaction: f.transaction,
        }
    }
}
