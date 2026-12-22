//! Writes annotations into the .sigmf-meta of a recording (issue #121), for
//! the signals of the Analysis window's Detection tab.
use crate::meta::SigmfAnnotation;
use bstr::{BStr, BString};
use std::cmp::Ordering;
use wvt_common::json::{self, Json};
use wvt_common::os::{error_text, replace_file, to_path};

/// "x.sigmf-data" or "x.sigmf-meta" -> "x.sigmf-meta"; `None` for other files.
pub fn meta_path(recording: &[u8]) -> Option<BString> {
    if recording.ends_with(b".sigmf-meta") {
        return Some(recording.into());
    }
    let stem = recording.strip_suffix(b".sigmf-data")?;
    Some([stem, b".sigmf-meta"].concat().into())
}

fn to_json(a: &SigmfAnnotation, generator: &[u8]) -> Json {
    let text = |s: &[u8]| Json::String(s.into());
    let mut m: Vec<(BString, Json)> = vec![("core:sample_start".into(), Json::Number(a.start as f64))];
    if let Some(n) = a.count {
        m.push(("core:sample_count".into(), Json::Number(n as f64)));
    }
    if let Some((lo, hi)) = a.band.filter(|b| b.0.is_finite() && b.1.is_finite()) {
        m.push(("core:freq_lower_edge".into(), Json::Number(lo)));
        m.push(("core:freq_upper_edge".into(), Json::Number(hi)));
    }
    if !a.label.is_empty() {
        m.push(("core:label".into(), text(&a.label)));
    }
    if !a.comment.is_empty() {
        m.push(("core:comment".into(), text(&a.comment)));
    }
    m.push(("core:generator".into(), text(generator)));
    Json::Object(m)
}

/// In the metadata file: removes the annotations whose core:generator is
/// `generator`, adds `add` (with this generator), and orders all of them by
/// core:sample_start. Everything else in the file stays; the layout becomes
/// wvt's. Returns the number of annotations removed. The file does not change
/// when it cannot be read, is not a JSON object, or cannot be written.
pub fn replace_annotations(meta_path: &[u8], generator: &[u8], add: &[SigmfAnnotation]) -> Result<usize, String> {
    let name = BStr::new(meta_path);
    let text = std::fs::read(to_path(meta_path)).map_err(|e| format!("cannot read {name}: {}", error_text(&e)))?;
    let mut meta = json::parse(&text).map_err(|e| format!("{name} is not valid JSON: {e}"))?;
    let Json::Object(members) = &mut meta else {
        return Err(format!("{name} is not a SigMF metadata object"));
    };
    // The last one, if the key is there twice.
    let at = members.iter().rposition(|(k, _)| k == "annotations").unwrap_or_else(|| {
        members.push(("annotations".into(), Json::Null));
        members.len() - 1
    });
    let mut anns = match std::mem::take(&mut members[at].1) {
        Json::Array(a) => a,
        Json::Null => Vec::new(),
        _ => return Err(format!("{name}: \"annotations\" is not an array")),
    };
    let before = anns.len();
    anns.retain(|a| !(a.is_object() && a.string("core:generator") == generator));
    let removed = before - anns.len();
    anns.extend(add.iter().map(|a| to_json(a, generator)));
    // SigMF wants the annotations in sample_start order; one without a start goes first.
    let start = |a: &Json| a.number("core:sample_start", -1.0);
    anns.sort_by(|a, b| start(a).partial_cmp(&start(b)).unwrap_or(Ordering::Equal)); // stable
    members[at].1 = Json::Array(anns);

    let mut out = Vec::new();
    json::write_indented(&meta, 2, 0, &mut out);
    out.push(b'\n');
    replace_file(meta_path, &out)?;
    Ok(removed)
}
