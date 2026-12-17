//! PipeWire output-device discovery (`pw-dump`).

use serde_json::Value;

// ---------------------------------------------------------------- devices

#[derive(Debug, Clone, PartialEq)]
pub struct OutputDevice {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

pub fn parse_pw_dump(json: &str) -> Vec<OutputDevice> {
    let Ok(Value::Array(objs)) = serde_json::from_str::<Value>(json) else { return vec![] };
    // default sink name lives in the "default" metadata object
    let default_sink = objs
        .iter()
        .filter(|o| o["type"] == "PipeWire:Interface:Metadata")
        .flat_map(|o| o["metadata"].as_array().cloned().unwrap_or_default())
        .find(|m| m["key"] == "default.audio.sink")
        .and_then(|m| m["value"]["name"].as_str().map(str::to_string));
    objs.iter()
        .filter(|o| o["type"] == "PipeWire:Interface:Node" && o["info"]["props"]["media.class"] == "Audio/Sink")
        .filter_map(|o| {
            let p = &o["info"]["props"];
            let name = p["node.name"].as_str()?.to_string();
            // Liquify's own effects chain is where audio goes *through*, not a device.
            if name == crate::playback::effects::SINK {
                return None;
            }
            let description = p["node.description"].as_str().or(p["node.nick"].as_str()).unwrap_or(&name).to_string();
            Some(OutputDevice { is_default: default_sink.as_deref() == Some(name.as_str()), name, description })
        })
        .collect()
}

pub fn list_output_devices() -> Vec<OutputDevice> {
    if !cfg!(target_os = "linux") {
        return vec![];
    }
    match crate::system::sandbox::command("pw-dump").output() {
        Ok(o) if o.status.success() => parse_pw_dump(&String::from_utf8_lossy(&o.stdout)),
        _ => vec![],
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sinks_and_default() {
        let j = r#"[
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Sink","node.name":"a","node.description":"Headset"}}},
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Source","node.name":"mic"}}},
          {"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Sink","node.name":"b"}}},
          {"type":"PipeWire:Interface:Metadata","metadata":[{"key":"default.audio.sink","value":{"name":"b"}}]}
        ]"#;
        let d = parse_pw_dump(j);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].description, "Headset");
        assert!(!d[0].is_default && d[1].is_default);
        assert_eq!(d[1].description, "b");
        assert!(parse_pw_dump("garbage").is_empty());
    }

}
