// Sky by NEXCORE · Created by Teo
// SPDX-License-Identifier: MPL-2.0

//! Append one self-contained glTF 2.0 animation without renumbering existing resources.
use crate::json::{self, JsonValue as J};
use base64::{Engine, engine::general_purpose::STANDARD};

pub(crate) const FORM: &str = "gltf_track expects new as a JSON string containing node (index), property (translation, scale or rotation), mode (absolute, or offset from rest for translation), times (increasing seconds), values (one vector per time), and optional interpolation (LINEAR or STEP). Read the current .gltf first. Matrix nodes are unsupported.";

// Model-facing example only for sessions with a writable glTF asset.
pub(crate) const GUIDANCE: &str = r#"For a new glTF transform track, read the scene then use action gltf_track, path and new. Omit old and edits. The tool builds embedded buffers, views and accessors itself. Example new (serialize as a JSON string): {"node":0,"property":"translation","mode":"offset","times":[0,1],"values":[[0,0,0],[0,1,0]]}. Adapt node, times and vectors to the task. Use absolute mode for rotations and scales."#;

fn object(entries: &[(&str, J)]) -> J {
    J::Object(
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}
fn number(n: impl ToString) -> J {
    J::Number(n.to_string())
}

fn append(doc: &mut J, key: &str, values: Vec<J>) -> Option<usize> {
    let J::Object(fields) = doc else { return None };
    if let Some((_, collection)) = fields.iter_mut().find(|(k, _)| k == key) {
        let J::Array(items) = collection else {
            return None;
        };
        let start = items.len();
        items.extend(values);
        Some(start)
    } else {
        fields.push((key.into(), J::Array(values)));
        Some(0)
    }
}

// Keep the source precision for offset math, while rejecting operands
// that cannot be represented as finite glTF FLOAT components.
fn component(v: &J) -> Option<f64> {
    let n = v.as_f64()?;
    (n as f32).is_finite().then_some(n)
}

pub(crate) fn apply(bytes: &[u8], spec: &str) -> Option<Vec<u8>> {
    let mut doc = json::parse_project_file(std::str::from_utf8(bytes).ok()?).ok()?;
    if doc.get("asset")?.get("version")?.as_str()? != "2.0" {
        return None;
    }
    let spec = json::parse(spec).ok()?;
    if spec.as_object()?.iter().any(|(k, _)| {
        !matches!(
            k.as_str(),
            "node" | "property" | "mode" | "times" | "values" | "interpolation"
        )
    }) {
        return None;
    }
    let index = usize::try_from(spec.get("node")?.as_u64()?).ok()?;
    let node = doc.get("nodes")?.as_array()?.get(index)?;
    node.as_object()?;
    if node.get("matrix").is_some() {
        return None;
    }
    let property = spec.get("property")?.as_str()?;
    let width = match property {
        "translation" | "scale" => 3,
        "rotation" => 4,
        _ => return None,
    };
    let interpolation = match spec.get("interpolation") {
        None => "LINEAR",
        Some(value) => value.as_str()?,
    };
    if !matches!(interpolation, "LINEAR" | "STEP") {
        return None;
    }
    let mut base = vec![0.0; width];
    match spec.get("mode")?.as_str()? {
        "offset" if property == "translation" => {
            if let Some(rest) = node.get("translation") {
                let xyz = rest.as_array()?;
                if xyz.len() != width {
                    return None;
                }
                for (b, v) in base.iter_mut().zip(xyz) {
                    *b = component(v)?;
                }
            }
        }
        "absolute" => {}
        _ => return None,
    }
    let times = spec.get("times")?.as_array()?;
    let samples = spec.get("values")?.as_array()?;
    let count = times.len();
    if !(1..=256).contains(&count) || samples.len() != count {
        return None;
    }
    let times = times
        .iter()
        .map(|t| component(t).map(|n| n as f32))
        .collect::<Option<Vec<_>>>()?;
    if times[0] < 0.0 || times.windows(2).any(|p| p[0] >= p[1]) {
        return None;
    }
    let mut data = Vec::with_capacity(count * (1 + width) * 4);
    for t in &times {
        data.extend_from_slice(&t.to_le_bytes());
    }
    let offset = data.len();
    for sample in samples {
        let v = sample.as_array()?;
        if v.len() != width {
            return None;
        }
        let mut length_squared = 0.0;
        for (coordinate, rest) in v.iter().zip(&base) {
            let value = (component(coordinate)? + rest) as f32;
            if !value.is_finite() {
                return None;
            }
            length_squared += f64::from(value).powi(2);
            data.extend_from_slice(&value.to_le_bytes());
        }
        if property == "rotation" && (length_squared - 1.0).abs() > 0.0001 {
            return None;
        }
    }
    let uri = format!(
        "data:application/octet-stream;base64,{}",
        STANDARD.encode(&data)
    );
    let buffer = append(
        &mut doc,
        "buffers",
        vec![object(&[
            ("byteLength", number(data.len())),
            ("uri", J::String(uri)),
        ])],
    )?;
    let view = |start, length| {
        object(&[
            ("buffer", number(buffer)),
            ("byteOffset", number(start)),
            ("byteLength", number(length)),
        ])
    };
    let input_view = append(
        &mut doc,
        "bufferViews",
        vec![view(0, offset), view(offset, data.len() - offset)],
    )?;
    let input = object(&[
        ("bufferView", number(input_view)),
        ("componentType", number(5126)),
        ("count", number(count)),
        ("type", J::String("SCALAR".into())),
        ("min", J::Array(vec![number(f64::from(times[0]))])),
        ("max", J::Array(vec![number(f64::from(times[count - 1]))])),
    ]);
    let output = object(&[
        ("bufferView", number(input_view + 1)),
        ("componentType", number(5126)),
        ("count", number(count)),
        (
            "type",
            J::String(if width == 4 { "VEC4" } else { "VEC3" }.into()),
        ),
    ]);
    let input_id = append(&mut doc, "accessors", vec![input, output])?;
    let sampler = object(&[
        ("input", number(input_id)),
        ("output", number(input_id + 1)),
        ("interpolation", J::String(interpolation.into())),
    ]);
    let target = object(&[
        ("node", number(index)),
        ("path", J::String(property.into())),
    ]);
    let channel = object(&[("sampler", number(0)), ("target", target)]);
    append(
        &mut doc,
        "animations",
        vec![object(&[
            ("samplers", J::Array(vec![sampler])),
            ("channels", J::Array(vec![channel])),
        ])],
    )?;
    let mut out = json::stringify(&doc).into_bytes();
    if bytes.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    } else if bytes.ends_with(b"\n") {
        out.push(b'\n');
    }
    (out.len() <= crate::patch_text::MAX_BYTES).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const DOC: &[u8] = br#"{"asset":{"version":"2.0"},"nodes":[{},{"translation":[-4,2,7]}],"buffers":[{"uri":"geometry.bin","byteLength":12}],"accessors":[],"extras":{"unchanged":true}}"#;
    const TRACK: &str = r#"{"node":1,"property":"translation","mode":"offset","times":[0,1.25],"values":[[0,0,0],[1,3,-2]],"interpolation":"STEP"}"#;

    #[test]
    fn appends_after_existing_resources_and_packs_local_pose() {
        let doc = json::parse(std::str::from_utf8(&apply(DOC, TRACK).unwrap()).unwrap()).unwrap();
        let buffers = doc.get("buffers").unwrap().as_array().unwrap();
        assert_eq!(
            buffers[0].get("uri").unwrap().as_str(),
            Some("geometry.bin")
        );
        let uri = buffers[1].get("uri").unwrap().as_str().unwrap();
        let data = STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        let floats: Vec<_> = data
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect();
        assert_eq!(floats, [0., 1.25, -4., 2., 7., -3., 5., 5.]);
        let second = apply(json::stringify(&doc).as_bytes(), TRACK).unwrap();
        let next = json::parse(std::str::from_utf8(&second).unwrap()).unwrap();
        for key in ["buffers", "bufferViews", "accessors", "animations"] {
            let old = doc.get(key).unwrap().as_array().unwrap();
            assert!(next.get(key).unwrap().as_array().unwrap().starts_with(old));
        }
    }

    #[test]
    fn preserves_terminal_line_ending() {
        for ending in ["", "\n", "\r\n"] {
            let input = [DOC, ending.as_bytes()].concat();
            let out = apply(&input, TRACK).unwrap();
            assert!(out.ends_with(format!("}}{ending}").as_bytes()));
        }
    }

    #[test]
    fn translation_rounds_only_after_adding_the_offset() {
        let doc = br#"{"asset":{"version":"2.0"},"nodes":[{},{"translation":[16777217,2,7]}]}"#;
        let spec = TRACK.replace("[1,3,-2]", "[-16777216,3,-2]");
        let out = apply(doc, &spec).unwrap();
        let data = json::parse(std::str::from_utf8(&out).unwrap()).unwrap();
        let buffer = &data.get("buffers").unwrap().as_array().unwrap()[0];
        let uri = buffer.get("uri").unwrap().as_str().unwrap();
        let packed = STANDARD.decode(uri.split_once(',').unwrap().1).unwrap();
        assert_eq!(&packed[20..24], &1.0_f32.to_le_bytes());
        assert!(apply(doc, &TRACK.replace("[1,3,-2]", "[1e60,3,-2]")).is_none());
        let big = std::str::from_utf8(doc)
            .unwrap()
            .replace("16777217", "3e38");
        assert!(apply(big.as_bytes(), &TRACK.replace("[1,3,-2]", "[3e38,3,-2]")).is_none());
    }

    #[test]
    fn rejects_invalid_spec_before_emitting_scene() {
        for bad in [
            TRACK.replace("1.25", "0"),
            TRACK.replace("[0,1.25]", "[1,1.000000001]"),
            TRACK.replace("1.25", "1e60"),
            TRACK.replace("offset", "unknown"),
            TRACK.replace("[1,3,-2]", "[1,3]"),
            TRACK.replace("translation", "rotation"),
            TRACK.replace("STEP", "invalid"),
        ] {
            assert!(apply(DOC, &bad).is_none());
        }
        let matrix = String::from_utf8(DOC.to_vec())
            .unwrap()
            .replace("\"translation\":[-4,2,7]", "\"matrix\":[]");
        assert!(apply(matrix.as_bytes(), TRACK).is_none());
    }
}
