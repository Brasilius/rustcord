use std::process::Command;

use serde::Deserialize;

use crate::model::{AudioDevice, AudioDeviceKind};

/// Manages microphone (input) and speaker (output) discovery and rotational selection.
#[derive(Debug, Clone)]
pub struct AudioDeviceManager {
    pub inputs: Vec<AudioDevice>,
    pub outputs: Vec<AudioDevice>,
    pub selected_input: usize,
    pub selected_output: usize,
}

impl AudioDeviceManager {
    pub fn discover() -> Self {
        let mut manager = Self {
            inputs: Vec::new(),
            outputs: Vec::new(),
            selected_input: 0,
            selected_output: 0,
        };
        manager.refresh();
        manager
    }

    pub fn refresh(&mut self) {
        let prev_in_id = self.current_input().map(|d| d.id.clone());
        let prev_out_id = self.current_output().map(|d| d.id.clone());

        let (mut inputs, mut outputs) = discover_via_pactl().unwrap_or_default();

        if inputs.is_empty() {
            inputs = discover_via_alsa(AudioDeviceKind::Input);
        }
        if outputs.is_empty() {
            outputs = discover_via_alsa(AudioDeviceKind::Output);
        }

        if inputs.is_empty() {
            inputs.push(AudioDevice {
                id: "default".to_string(),
                name: "default".to_string(),
                description: "System Default Microphone".to_string(),
                kind: AudioDeviceKind::Input,
                is_default: true,
            });
        }
        if outputs.is_empty() {
            outputs.push(AudioDevice {
                id: "default".to_string(),
                name: "default".to_string(),
                description: "System Default Speaker".to_string(),
                kind: AudioDeviceKind::Output,
                is_default: true,
            });
        }

        self.selected_input = prev_in_id
            .as_deref()
            .and_then(|id| inputs.iter().position(|d| d.id == id))
            .or_else(|| inputs.iter().position(|d| d.is_default))
            .unwrap_or(0);

        self.selected_output = prev_out_id
            .as_deref()
            .and_then(|id| outputs.iter().position(|d| d.id == id))
            .or_else(|| outputs.iter().position(|d| d.is_default))
            .unwrap_or(0);

        self.inputs = inputs;
        self.outputs = outputs;
    }

    pub fn current_input(&self) -> Option<&AudioDevice> {
        self.inputs.get(self.selected_input)
    }

    pub fn current_output(&self) -> Option<&AudioDevice> {
        self.outputs.get(self.selected_output)
    }

    /// Rotational wrap-around index calculator (`+1` next, `-1` prev).
    pub fn rotate_index(current: usize, len: usize, delta: isize) -> usize {
        if len == 0 {
            return 0;
        }
        (current as isize + delta).rem_euclid(len as isize) as usize
    }

    #[cfg(test)]
    pub fn rotate_input(&mut self, delta: isize) {
        self.selected_input = Self::rotate_index(self.selected_input, self.inputs.len(), delta);
    }

    #[cfg(test)]
    pub fn rotate_output(&mut self, delta: isize) {
        self.selected_output = Self::rotate_index(self.selected_output, self.outputs.len(), delta);
    }
}

#[derive(Debug, Deserialize)]
struct PactlNode {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    monitor_source: Option<String>,
}

fn discover_via_pactl() -> Option<(Vec<AudioDevice>, Vec<AudioDevice>)> {
    let default_source = run_stdout("pactl", &["get-default-source"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let default_sink = run_stdout("pactl", &["get-default-sink"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let sources_json = run_stdout("pactl", &["-f", "json", "list", "sources"]);
    let sinks_json = run_stdout("pactl", &["-f", "json", "list", "sinks"]);

    if let (Some(src_raw), Some(snk_raw)) = (sources_json, sinks_json) {
        let inputs = parse_pactl_json(&src_raw, AudioDeviceKind::Input, &default_source);
        let outputs = parse_pactl_json(&snk_raw, AudioDeviceKind::Output, &default_sink);
        if !inputs.is_empty() || !outputs.is_empty() {
            return Some((inputs, outputs));
        }
    }

    // Fallback to `pactl list short` for older PulseAudio installations.
    let src_short = run_stdout("pactl", &["list", "short", "sources"])?;
    let snk_short = run_stdout("pactl", &["list", "short", "sinks"])?;
    let inputs = parse_pactl_short(&src_short, AudioDeviceKind::Input, &default_source);
    let outputs = parse_pactl_short(&snk_short, AudioDeviceKind::Output, &default_sink);
    Some((inputs, outputs))
}

fn parse_pactl_json(raw: &str, kind: AudioDeviceKind, default_name: &str) -> Vec<AudioDevice> {
    let Ok(nodes) = serde_json::from_str::<Vec<PactlNode>>(raw) else {
        return Vec::new();
    };
    nodes
        .into_iter()
        .filter(|n| {
            // Exclude sink monitor loopback devices from microphone list.
            if kind == AudioDeviceKind::Input
                && (n.name.ends_with(".monitor")
                    || n.description.to_ascii_lowercase().starts_with("monitor of "))
            {
                return false;
            }
            let _ = &n.monitor_source;
            true
        })
        .map(|n| {
            let is_default = !default_name.is_empty() && n.name == default_name;
            let desc = if n.description.trim().is_empty() {
                n.name.clone()
            } else {
                n.description
            };
            AudioDevice {
                id: n.name.clone(),
                name: n.name,
                description: desc,
                kind,
                is_default,
            }
        })
        .collect()
}

fn parse_pactl_short(raw: &str, kind: AudioDeviceKind, default_name: &str) -> Vec<AudioDevice> {
    raw.lines()
        .filter_map(|line| {
            let mut cols = line.split('\t');
            let _idx = cols.next()?;
            let name = cols.next()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            if kind == AudioDeviceKind::Input && name.ends_with(".monitor") {
                return None;
            }
            Some(AudioDevice {
                is_default: name == default_name,
                id: name.clone(),
                description: name.clone(),
                name,
                kind,
            })
        })
        .collect()
}

fn discover_via_alsa(kind: AudioDeviceKind) -> Vec<AudioDevice> {
    let bin = match kind {
        AudioDeviceKind::Input => "arecord",
        AudioDeviceKind::Output => "aplay",
    };
    let Some(output) = run_stdout(bin, &["-L"]) else {
        return Vec::new();
    };

    let mut devices = Vec::new();
    let mut lines = output.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with(char::is_whitespace) || line.trim().is_empty() {
            continue;
        }
        let id = line.trim().to_string();
        if id == "null" || id.starts_with("surround") || id.starts_with("iec958") {
            continue;
        }
        let mut desc = id.clone();
        if let Some(next) = lines.peek() {
            if next.starts_with(char::is_whitespace) {
                desc = next.trim().to_string();
            }
        }
        devices.push(AudioDevice {
            is_default: id == "default" || id == "pipewire" || id == "pulse",
            name: id.clone(),
            id,
            description: desc,
            kind,
        });
    }
    devices
}

fn run_stdout(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pactl_json_and_excludes_monitors() {
        let json = r#"[
            {"name":"alsa_input.usb-Blue_Yeti","description":"Blue Yeti Stereo Microphone"},
            {"name":"alsa_output.pci.analog-stereo.monitor","description":"Monitor of Built-in Audio"},
            {"name":"alsa_input.pci.analog-stereo","description":"Built-in Audio Microphone"}
        ]"#;
        let parsed = parse_pactl_json(json, AudioDeviceKind::Input, "alsa_input.usb-Blue_Yeti");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].description, "Blue Yeti Stereo Microphone");
        assert!(parsed[0].is_default);
        assert_eq!(parsed[1].description, "Built-in Audio Microphone");
    }

    #[test]
    fn rotational_device_selection_wraps_both_ways() {
        let mut mgr = AudioDeviceManager {
            inputs: vec![
                AudioDevice {
                    id: "mic1".into(),
                    name: "mic1".into(),
                    description: "Mic 1".into(),
                    kind: AudioDeviceKind::Input,
                    is_default: true,
                },
                AudioDevice {
                    id: "mic2".into(),
                    name: "mic2".into(),
                    description: "Mic 2".into(),
                    kind: AudioDeviceKind::Input,
                    is_default: false,
                },
                AudioDevice {
                    id: "mic3".into(),
                    name: "mic3".into(),
                    description: "Mic 3".into(),
                    kind: AudioDeviceKind::Input,
                    is_default: false,
                },
            ],
            outputs: vec![
                AudioDevice {
                    id: "spk1".into(),
                    name: "spk1".into(),
                    description: "Speaker 1".into(),
                    kind: AudioDeviceKind::Output,
                    is_default: true,
                },
                AudioDevice {
                    id: "spk2".into(),
                    name: "spk2".into(),
                    description: "Speaker 2".into(),
                    kind: AudioDeviceKind::Output,
                    is_default: false,
                },
            ],
            selected_input: 0,
            selected_output: 0,
        };

        mgr.rotate_input(-1);
        assert_eq!(mgr.current_input().unwrap().id, "mic3");
        mgr.rotate_input(1);
        assert_eq!(mgr.current_input().unwrap().id, "mic1");
        mgr.rotate_input(2);
        assert_eq!(mgr.current_input().unwrap().id, "mic3");

        mgr.rotate_output(1);
        assert_eq!(mgr.current_output().unwrap().id, "spk2");
        mgr.rotate_output(1);
        assert_eq!(mgr.current_output().unwrap().id, "spk1");
    }
}
