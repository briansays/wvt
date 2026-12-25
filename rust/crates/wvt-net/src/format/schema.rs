//! The field names of a .proto file (issue #118, phase 2): a format file can give
//! `proto = FILE` and `message = NAME`, and then name its fields (`iq.rate_hz`) in place
//! of numbers and types. Used only while a format file is read: the decoder works with
//! the numbers.
use std::path::Path;

use bstr::{BString, ByteSlice};
use prost_reflect::{EnumDescriptor, FieldDescriptor, FileDescriptor, Kind, MessageDescriptor, Syntax};
use protox::file::{File, FileResolver};
use wvt_common::os;

use super::proto::ProtoType;
use crate::wire::digits;

/// A field that a path names.
#[derive(Debug, Clone)]
pub struct SchemaField {
    pub path: Vec<u32>,
    /// "iq.rate_hz".
    pub name: String,
    pub kind: FieldKind,
    pub repeated: bool,
    /// A repeated number field that the .proto packs.
    pub packed: bool,
}
#[derive(Debug, Clone)]
pub enum FieldKind {
    Message,
    Enum(EnumDescriptor),
    Scalar(ProtoType),
}

/// Files by the name in the .proto file, from one folder.
struct Folder(BString);
impl FileResolver for Folder {
    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        File::open(name, Path::new(&*os::to_path(&os::join(&self.0, name))))
    }
}

fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.collect::<Vec<_>>().join(", ")
}

/// The selected message of a .proto file.
pub struct Schema(MessageDescriptor);
impl Schema {
    /// Reads `path` (and the files that it imports, from its folder) and selects a
    /// message: a full name ("wvt.example.Envelope"), a name in the package of the file
    /// ("Envelope"), or "" when the file has one top-level message.
    pub fn load(path: &[u8], message: &str) -> Result<Schema, String> {
        let file = os::base_name(path).to_str_lossy();
        let mut compiler = protox::Compiler::with_file_resolver(Folder(os::dir_name(path).into()));
        // The debug form has the position: "file:line:column: message".
        compiler.open_file(&*file).map_err(|e| match e.is_file_not_found() && e.file().is_none_or(|f| f == file) {
            true => format!("{file}: File not found."),
            false => format!("{e:?}"),
        })?;
        let pool = compiler.descriptor_pool();
        let top: Vec<MessageDescriptor> =
            pool.get_file_by_name(&file).iter().flat_map(FileDescriptor::messages).collect();
        if message.is_empty() {
            return match &top[..] {
                [one] => Ok(Schema(one.clone())),
                _ => Err(format!("set message = NAME: {file} has {} top-level messages", top.len())),
            };
        }
        let in_package = || {
            let package = pool.get_file_by_name(&file)?.package_name().to_string();
            pool.get_message_by_name(&format!("{package}.{message}"))
        };
        pool.get_message_by_name(message).or_else(in_package).map(Schema).ok_or_else(|| {
            let names = list(top.iter().map(MessageDescriptor::full_name));
            let names = if names.is_empty() { "it has none" } else { &names };
            format!("no message '{message}' in {file} ({names})")
        })
    }
    pub fn message_name(&self) -> &str {
        self.0.full_name()
    }

    /// A path of field names or numbers, from the selected message: "iq.rate_hz", "2.3",
    /// "iq.3".
    pub fn resolve(&self, path: &str) -> Result<SchemaField, String> {
        if path.is_empty() || path.ends_with('.') {
            return Err(format!("'{path}' is not a field"));
        }
        let mut message = self.0.clone();
        let mut out = SchemaField {
            path: Vec::new(),
            name: String::new(),
            kind: FieldKind::Message,
            repeated: false,
            packed: false,
        };
        let mut parts = path.split('.').peekable();
        while let Some(p) = parts.next() {
            let field = match !p.is_empty() && p.len() <= 10 && p.bytes().all(|c| c.is_ascii_digit()) {
                true => digits(p, 10).and_then(|n| message.get_field(n)),
                false => message.get_field_by_name(p),
            };
            let Some(f) = field else {
                let fields = &message.descriptor_proto().field;
                let mut names = list(fields.iter().take(12).map(|f| f.name()));
                if fields.len() > 12 {
                    names += ", ...";
                }
                let names = if names.is_empty() { "none" } else { &names };
                return Err(format!("{} has no field '{p}' ({names})", message.full_name()));
            };
            if !out.name.is_empty() {
                out.name.push('.');
            }
            out.name += f.name();
            out.path.push(f.number());
            if f.is_map() {
                return Err(format!("{} is a map: wvt does not read maps", out.name));
            }
            if f.is_group() {
                return Err(format!("{} is a group: wvt does not read groups", out.name));
            }
            match (parts.peek(), f.kind()) {
                (Some(_), Kind::Message(m)) => message = m,
                (Some(next), _) => {
                    return Err(format!("{} is not a message, so it has no field '{next}'", out.name));
                }
                (None, _) => {
                    out.kind = kind(&f);
                    out.repeated = f.is_list();
                    // Not `f.is_packed()`: it is set before protox reads the options.
                    let option = f.field_descriptor_proto().options.as_ref().and_then(|o| o.packed);
                    out.packed = out.repeated && option.unwrap_or(f.parent_file().syntax() == Syntax::Proto3);
                }
            }
        }
        Ok(out)
    }
}

/// The number of the value `name` of an enum.
pub fn enum_value(e: &EnumDescriptor, name: &str) -> Result<i32, String> {
    e.get_value_by_name(name).map(|v| v.number()).ok_or_else(|| {
        let names = list(e.enum_descriptor_proto().value.iter().take(12).map(|v| v.name()));
        format!("{} has no value '{name}' ({names})", e.full_name())
    })
}

fn kind(f: &FieldDescriptor) -> FieldKind {
    use ProtoType as T;
    FieldKind::Scalar(match f.kind() {
        Kind::Message(_) => return FieldKind::Message,
        Kind::Enum(e) => return FieldKind::Enum(e),
        Kind::Double => T::Double,
        Kind::Float => T::Float,
        Kind::Int32 => T::Int32,
        Kind::Int64 => T::Int64,
        Kind::Uint32 => T::Uint32,
        Kind::Uint64 => T::Uint64,
        Kind::Sint32 => T::Sint32,
        Kind::Sint64 => T::Sint64,
        Kind::Fixed32 => T::Fixed32,
        Kind::Fixed64 => T::Fixed64,
        Kind::Sfixed32 => T::Sfixed32,
        Kind::Sfixed64 => T::Sfixed64,
        Kind::Bool => T::Bool,
        Kind::String => T::String,
        Kind::Bytes => T::Bytes,
    })
}
