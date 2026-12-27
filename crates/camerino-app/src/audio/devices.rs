use std::process::Command;

#[derive(Clone, Debug)]
pub struct AudioDevice {
    pub name: String,
    pub description: String,
    pub is_monitor: bool,
}

fn run_pactl(args: &[&str]) -> Option<String> {
    let output = Command::new("pactl")
        .args(args)
        .env_remove("PULSE_SINK")
        .env_remove("PULSE_SOURCE")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Names of all PipeWire sources, including sink monitors, from one `pactl`
/// call. Returns `None` when `pactl` cannot be queried.
pub fn list_source_names() -> Option<Vec<String>> {
    let text = run_pactl(&["list", "short", "sources"])?;
    Some(parse_short_source_names(&text))
}

/// Parses `pactl list short sources`, whose columns are
/// `<index>\t<name>\t<driver>\t<spec>\t<state>`. The source name is the second
/// column, not the first (which is the numeric index).
fn parse_short_source_names(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn default_sink() -> Option<String> {
    run_pactl(&["get-default-sink"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            run_pactl(&["info"]).and_then(|info| {
                info.lines()
                    .find_map(|l| l.strip_prefix("Default Sink:"))
                    .map(|s| s.trim().to_string())
            })
        })
}

pub fn default_source() -> Option<String> {
    run_pactl(&["get-default-source"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            run_pactl(&["info"]).and_then(|info| {
                info.lines()
                    .find_map(|l| l.strip_prefix("Default Source:"))
                    .map(|s| s.trim().to_string())
            })
        })
}

fn parse_blocks(text: &str) -> Vec<Vec<(String, String)>> {
    let mut blocks = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some((key, value)) = line.trim().split_once(':') {
            current.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

fn field(block: &[(String, String)], key: &str) -> Option<String> {
    block.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

pub fn list_sinks() -> Vec<AudioDevice> {
    let Some(text) = run_pactl(&["list", "sinks"]) else {
        return Vec::new();
    };
    parse_blocks(&text)
        .into_iter()
        .filter_map(|block| {
            let name = field(&block, "Name")?;
            let description = field(&block, "Description").unwrap_or_else(|| name.clone());
            Some(AudioDevice {
                name,
                description,
                is_monitor: false,
            })
        })
        .collect()
}

pub fn list_sources() -> Vec<AudioDevice> {
    let Some(text) = run_pactl(&["list", "sources"]) else {
        return Vec::new();
    };
    parse_blocks(&text)
        .into_iter()
        .filter_map(|block| {
            let name = field(&block, "Name")?;
            let description = field(&block, "Description").unwrap_or_else(|| name.clone());
            let monitor_of = field(&block, "Monitor of Sink").filter(|s| s != "n/a");
            Some(AudioDevice {
                name,
                description,
                is_monitor: monitor_of.is_some(),
            })
        })
        .collect()
}

fn unload_existing_browser_sinks(name: &str) {
    let marker = format!("sink_name={name}");
    if let Some(text) = run_pactl(&["list", "short", "modules"]) {
        for line in text.lines() {
            let mut parts = line.split('\t');
            let Some(id) = parts.next() else { continue };
            let Some(mod_name) = parts.next() else {
                continue;
            };
            let args = parts.next().unwrap_or("");
            if mod_name == "module-null-sink" && args.contains(&marker) {
                let _ = run_pactl(&["unload-module", id.trim()]);
            }
        }
    }
}

pub fn load_null_sink(name: &str) -> Option<String> {
    unload_existing_browser_sinks(name);
    let sink_arg = format!("sink_name={name}");
    let prop_arg = "sink_properties=device.description=CamerinoBrowser";
    run_pactl(&["load-module", "module-null-sink", &sink_arg, prop_arg])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn unload_module(id: &str) {
    if !id.is_empty() {
        let _ = run_pactl(&["unload-module", id]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_source_names_not_numeric_indices() {
        let output = "59\talsa_output.hdmi.monitor\tPipeWire\ts32le 2ch 48000Hz\tSUSPENDED\n\
                      60\talsa_input.usb-mic.analog-stereo\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n";
        assert_eq!(
            parse_short_source_names(output),
            vec![
                "alsa_output.hdmi.monitor".to_string(),
                "alsa_input.usb-mic.analog-stereo".to_string(),
            ]
        );
    }
}
