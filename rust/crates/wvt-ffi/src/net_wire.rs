//! A stream format as `src/net/zmq_format.h` has it: every part of each encoding, with
//! flags for the ones that are set. The C++ side is in `rust/cpp/zmq_format.cpp`.
use bstr::BString;
use wvt_net::format::{
    Encoding, Entry, Fixed, HeaderField, HeaderLayout, HeaderMatch, MatchValue, Number, ProtoField, ProtoLayout,
    ProtoMatch, ProtoType, SampleLayout, Samples, SchemaName, SocketType, StreamFormat, Target,
};
use wvt_net::wire::UdpAddress;

use crate::wire::{wire_enum, In, Wire};

wire_enum!(SocketType: Dish, Sub, Pull);
wire_enum!(Number: U8, I8, U16, I16, U32, I32, U64, I64, F32, F64);
wire_enum!(ProtoType: Double, Float, Int32, Int64, Uint32, Uint64, Sint32, Sint64, Fixed32, Fixed64, Sfixed32,
    Sfixed64, Bool, Enum, Bytes, String);

impl Wire for Option<HeaderField> {
    fn put(&self, o: &mut Vec<u8>) {
        let f = self.unwrap_or(HeaderField { ty: Number::U8, big_endian: false, offset: 0, scale: 1.0 });
        (self.is_some(), f.ty, f.big_endian).put(o);
        (f.offset, f.scale).put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        let (set, ty, big_endian) = i.get()?;
        let (offset, scale) = i.get()?;
        Some(bool::then_some(set, HeaderField { ty, big_endian, offset, scale }))
    }
}
impl Wire for HeaderMatch {
    fn put(&self, o: &mut Vec<u8>) {
        self.name.put(o);
        self.offset.put(o);
        BString::from(&self.bytes[..]).put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        Some(HeaderMatch { name: i.get()?, offset: i.get()?, bytes: i.get::<BString>()?.into() })
    }
}
impl Wire for Option<ProtoField> {
    fn put(&self, o: &mut Vec<u8>) {
        let none =
            ProtoField { ty: ProtoType::Double, path: Vec::new(), name: String::new(), scale: 1.0, packed: true };
        let f = self.as_ref().unwrap_or(&none);
        (self.is_some(), f.ty).put(o);
        f.path.put(o);
        f.name.put(o);
        (f.scale, f.packed).put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        let set: bool = i.get()?;
        let f = ProtoField { ty: i.get()?, path: i.get()?, name: i.get()?, scale: i.get()?, packed: i.get()? };
        Some(set.then_some(f))
    }
}
impl Wire for ProtoMatch {
    fn put(&self, o: &mut Vec<u8>) {
        let (kind, raw, text) = match &self.value {
            MatchValue::Raw(v) => (0, *v, BString::default()),
            MatchValue::Text(t) => (1, 0, t.clone()),
            MatchValue::Present => (2, 0, BString::default()),
        };
        self.name.put(o);
        (kind, self.ty).put(o);
        self.path.put(o);
        (raw, text).put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        let (name, kind, ty, path) = i.get::<(String, i32, ProtoType, Vec<u32>)>()?;
        let (raw, text) = i.get()?;
        let value = match kind {
            0 => MatchValue::Raw(raw),
            1 => MatchValue::Text(text),
            2 => MatchValue::Present,
            _ => return None,
        };
        Some(ProtoMatch { name, ty, path, value })
    }
}

impl Wire for StreamFormat {
    fn put(&self, o: &mut Vec<u8>) {
        let (no_header, header) = (HeaderLayout::default(), &self.encoding);
        let header = if let Encoding::Binary(h) = header { h } else { &no_header };
        let proto = if let Encoding::Protobuf(p) = &self.encoding { Some(&**p) } else { None };
        [&self.id, &self.name, &self.description].iter().for_each(|s| s.put(o));
        self.path.put(o);
        (self.is_builtin(), i32::from(proto.is_some())).put(o);
        (self.socket, self.tcp(), self.bind).put(o);
        self.address.put(o);
        self.topic.put(o);
        self.group.put(o);
        (self.frame.unwrap_or(0), self.max_bytes, header.bytes).put(o);
        header.matches.put(o);
        [&header.fc, &header.rate, &header.gain, &header.time_ns].iter().for_each(|f| f.put(o));
        [&header.index, &header.seq, &header.count].iter().for_each(|f| f.put(o));
        (self.samples.fmt, self.samples.big_endian, self.samples.swap_iq).put(o);
        (self.fixed.rate, self.fixed.fc, self.fixed.gain).put(o);

        let schema = proto.and_then(|p| p.schema.as_ref());
        schema.map_or("", |s| &s.file).to_string().put(o);
        schema.map_or("", |s| &s.message).to_string().put(o);
        proto.map_or(&Vec::new(), |p| &p.matches).put(o);
        let none = None;
        let mut field = |f: fn(&ProtoLayout) -> &Option<ProtoField>| proto.map_or(&none, f).put(o);
        field(|p| &p.fc);
        field(|p| &p.rate);
        field(|p| &p.gain);
        field(|p| &p.time_ns);
        field(|p| &p.index);
        field(|p| &p.seq);
        let samples = match proto.map(|p| &p.samples) {
            None => [None, None, None],
            Some(Samples::Interleaved(f)) => [Some(f.clone()), None, None],
            Some(Samples::Split { i, q }) => [None, Some(i.clone()), Some(q.clone())],
        };
        samples.put(o);
    }
    fn get(i: &mut In) -> Option<Self> {
        let [id, name, description] = i.get::<[String; 3]>()?;
        let path = i.get()?;
        let (builtin, protobuf) = i.get::<(bool, i32)>()?;
        let (socket, _tcp, bind) = i.get::<(SocketType, bool, bool)>()?;
        let (address, topic, group) = i.get()?;
        let (frame, max_bytes, bytes) = i.get::<(usize, usize, usize)>()?;
        let matches = i.get()?;
        let [fc, rate, gain, time_ns, index, seq, count] = i.get()?;
        let header = HeaderLayout { bytes, matches, fc, rate, gain, time_ns, index, seq, count };
        let (fmt, big_endian, swap_iq) = i.get()?;
        let (rate, fc, gain) = i.get()?;
        let fixed = Fixed { rate, fc, gain };

        let (file, message) = i.get::<(String, String)>()?;
        let matches = i.get()?;
        let [fc, rate, gain, time_ns, index, seq] = i.get()?;
        let samples = match i.get::<[Option<ProtoField>; 3]>()? {
            [Some(f), ..] => Some(Samples::Interleaved(f)),
            [None, Some(i), Some(q)] => Some(Samples::Split { i, q }),
            _ => None,
        };
        let encoding = match (builtin, protobuf) {
            (true, _) => Encoding::Wvt,
            (_, 0) => Encoding::Binary(header),
            _ => {
                let schema = (!file.is_empty()).then_some(SchemaName { file, message });
                let samples = samples?;
                Encoding::Protobuf(ProtoLayout { schema, matches, fc, rate, gain, time_ns, index, seq, samples }.into())
            }
        };
        Some(StreamFormat {
            id,
            name,
            description,
            path,
            encoding,
            socket,
            bind,
            address,
            topic,
            group,
            frame: (frame > 0).then_some(frame),
            max_bytes,
            samples: SampleLayout { fmt, big_endian, swap_iq },
            fixed,
        })
    }
}

/// `StreamFormatEntry`. A file with an error has only the id, the name and the path.
pub fn put_entry(e: Entry, o: &mut Vec<u8>) {
    let (f, error) = match e.format {
        Ok(f) => (f, String::new()),
        Err(error) => {
            // The values of `StreamFormat{}` in C++.
            let b = StreamFormat::builtin();
            let encoding = Encoding::Binary(HeaderLayout::default());
            let (id, name, path) = (e.id, e.name, e.path);
            (StreamFormat { id, name, path, description: String::new(), encoding, max_bytes: 1 << 20, ..b }, error)
        }
    };
    f.put(o);
    error.put(o);
    e.warnings.put(o);
}
fn put_udp(a: Option<&UdpAddress>, o: &mut Vec<u8>) {
    let a = a.cloned().unwrap_or(UdpAddress { iface: String::new(), ip: [0; 4], port: wvt_net::wire::DEFAULT_PORT });
    a.iface.put(o);
    std::net::Ipv4Addr::from(a.ip).to_string().put(o);
    (a.port, a.multicast()).put(o);
}
/// `StreamAddress`.
impl Wire for UdpAddress {
    fn put(&self, o: &mut Vec<u8>) {
        put_udp(Some(self), o);
    }
    /// C++ never sends one.
    fn get(_: &mut In) -> Option<Self> {
        None
    }
}
/// `FormatEndpoint`.
pub fn put_target(t: &Target, o: &mut Vec<u8>) {
    (t.endpoint(), t.to_string(), t.port()).put(o);
    // Without a UDP address, C++ keeps its empty one.
    matches!(t, Target::Udp(_)).put(o);
    put_udp(if let Target::Udp(a) = t { Some(a) } else { None }, o);
    matches!(t, Target::Wvt(_)).put(o);
    match t {
        Target::Wvt(e) => (e.host.clone(), e.port).put(o),
        _ => (String::new(), wvt_net::wire::DEFAULT_PORT).put(o),
    }
}
