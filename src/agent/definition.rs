//! A playtest definition: one TOML file holding the goal, the model and its parameters, the
//! budget, the tools and the ending (ADR 0025). Unknown keys are refused, so a misspelt
//! `temprature` fails loudly instead of running with the default.
//!
//! ```toml
//! [playtest]
//! name = "settings-volume"
//! goal = "Open Settings, set the volume to about 80%, go back, and check it stayed."
//!
//! [model]
//! provider = "scripted"          # later: ollama, openai, openrouter, anthropic
//! model = "script"
//! temperature = 0.0
//! seed = 7
//!
//! [[model.script]]               # the scripted model's turns
//! calls = [{ tool = "ui_tree", arguments = { clickable_only = true } }]
//! input_tokens = 900
//! output_tokens = 30
//!
//! [budget]
//! max_turns = 20
//! max_seconds = 300
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The providers this build can run. The rig-backed ones are ADR 0025's next step.
const PROVIDERS: &[&str] = &["scripted"];
/// Providers the definition format already names, refused until they're built.
const PLANNED_PROVIDERS: &[&str] = &["ollama", "openai", "openrouter", "anthropic"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Definition {
    pub playtest: Meta,
    pub model: ModelSpec,
    #[serde(default)]
    pub budget: Budget,
    #[serde(default)]
    pub tools: Tools,
    #[serde(default)]
    pub end: End,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Meta {
    /// A short name: the session's `identify` label, and the report's title.
    pub name: String,
    /// What to test, in the model's words: the first user message.
    pub goal: String,
    /// Added to the runner's system prompt (house rules, the game's controls).
    #[serde(default)]
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelSpec {
    pub provider: String,
    pub model: String,
    /// The provider's endpoint (a local Ollama, an OpenAI-compatible server).
    #[serde(default)]
    pub base_url: Option<String>,
    /// The environment variable holding the API key: never the key itself.
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub seed: Option<u64>,
    /// Output tokens per turn.
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// The scripted model's turns, in order.
    #[serde(default)]
    pub script: Vec<ScriptTurn>,
}

/// One scripted turn: what the "model" says and which tools it calls, and the usage it
/// reports (so accounting is tested exactly).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScriptTurn {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub calls: Vec<ScriptCall>,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScriptCall {
    pub tool: String,
    #[serde(default = "empty_object")]
    pub arguments: Value,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Budget {
    /// Model turns (requests) at most.
    #[serde(default = "default_turns")]
    pub max_turns: u32,
    /// Input + output tokens at most, over the run; none: no token limit.
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// Wall time at most.
    #[serde(default = "default_seconds")]
    pub max_seconds: u64,
}

fn default_turns() -> u32 {
    40
}

fn default_seconds() -> u64 {
    600
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_turns: default_turns(),
            max_tokens: None,
            max_seconds: default_seconds(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tools {
    /// The tools the model sees; none: the session's listed tools (the core set) after
    /// `enable_groups`. `identify` is the runner's and never shown; `submit_report` always is.
    #[serde(default)]
    pub allow: Option<Vec<String>>,
    /// `enable_tools` groups to list before the model starts.
    #[serde(default)]
    pub enable_groups: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct End {
    /// End the game when the playtest ends (`exit_game`, code 0 pass, 1 fail, 2 blocked).
    #[serde(default = "yes")]
    pub exit_game: bool,
}

fn yes() -> bool {
    true
}

impl Default for End {
    fn default() -> Self {
        Self { exit_game: true }
    }
}

/// A definition as read: the parsed file, its path and the hash of its bytes.
#[derive(Debug, Clone)]
pub(crate) struct Loaded {
    pub definition: Definition,
    pub path: PathBuf,
    /// FNV-1a 64 of the file's bytes, hex: the same file is the same playtest.
    pub hash: String,
}

/// Reads and checks a definition file.
pub(crate) fn load(path: &Path) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("playtest {}: {error}", path.display()))?;
    let definition =
        parse(&text).map_err(|error| format!("playtest {}: {error}", path.display()))?;
    Ok(Loaded {
        definition,
        path: path.to_owned(),
        hash: format!("{:016x}", fnv1a64(text.as_bytes())),
    })
}

/// Parses and checks a definition's text.
pub(crate) fn parse(text: &str) -> Result<Definition, String> {
    let definition: Definition = toml::from_str(text).map_err(|error| error.to_string())?;
    definition.check()?;
    Ok(definition)
}

impl Definition {
    fn check(&self) -> Result<(), String> {
        let provider = self.model.provider.as_str();
        if PLANNED_PROVIDERS.contains(&provider) {
            return Err(format!(
                "model.provider \"{provider}\" isn't built yet (ADR 0025's next step); this \
                 build runs: {}",
                PROVIDERS.join(", ")
            ));
        }
        if !PROVIDERS.contains(&provider) {
            return Err(format!(
                "model.provider \"{provider}\" is unknown; this build runs: {}",
                PROVIDERS.join(", ")
            ));
        }
        if provider == "scripted" && self.model.script.is_empty() {
            return Err("model.provider \"scripted\" needs [[model.script]] turns".into());
        }
        if provider != "scripted" && !self.model.script.is_empty() {
            return Err("[[model.script]] is only for model.provider \"scripted\"".into());
        }
        if self.playtest.name.trim().is_empty() || self.playtest.goal.trim().is_empty() {
            return Err("playtest.name and playtest.goal must not be empty".into());
        }
        if !(1..=1000).contains(&self.budget.max_turns) {
            return Err("budget.max_turns must be 1..=1000".into());
        }
        if !(1..=86_400).contains(&self.budget.max_seconds) {
            return Err("budget.max_seconds must be 1..=86400".into());
        }
        if let Some(temperature) = self.model.temperature
            && !(0.0..=2.0).contains(&temperature)
        {
            return Err("model.temperature must be 0..=2".into());
        }
        for (turn, script) in self.model.script.iter().enumerate() {
            for call in &script.calls {
                if !call.arguments.is_object() {
                    return Err(format!(
                        "model.script turn {}: {}'s arguments must be a table",
                        turn + 1,
                        call.tool
                    ));
                }
            }
        }
        Ok(())
    }
}

/// FNV-1a, 64 bits: a stable hash with no dependency, for telling definitions apart (not
/// for security).
fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
[playtest]
name = "t"
goal = "Open Settings."

[model]
provider = "scripted"
model = "script"

[[model.script]]
calls = [{ tool = "click_node", arguments = { text_contains = "Settings" } }]
input_tokens = 10
"#;

    #[test]
    fn a_definition_takes_its_defaults_and_refuses_unknown_keys() {
        let definition = parse(MINIMAL).unwrap();
        assert_eq!(definition.budget.max_turns, 40);
        assert!(definition.end.exit_game);
        assert_eq!(
            definition.model.script[0].calls[0].arguments["text_contains"],
            serde_json::json!("Settings")
        );
        let misspelt =
            MINIMAL.replace("model = \"script\"", "model = \"script\"\ntemprature = 0.0");
        let error = parse(&misspelt).unwrap_err();
        assert!(error.contains("temprature"), "{error}");
    }

    #[test]
    fn definitions_are_checked() {
        let planned = MINIMAL.replace("\"scripted\"", "\"ollama\"");
        assert!(parse(&planned).unwrap_err().contains("isn't built yet"));
        let unknown = MINIMAL.replace("\"scripted\"", "\"gpt\"");
        assert!(parse(&unknown).unwrap_err().contains("unknown"));
        let empty = MINIMAL.split("[[model.script]]").next().unwrap();
        assert!(parse(empty).unwrap_err().contains("needs [[model.script]]"));
        let turns = format!("{MINIMAL}\n[budget]\nmax_turns = 0\n");
        assert!(parse(&turns).unwrap_err().contains("max_turns"));
        let hot = MINIMAL.replace(
            "model = \"script\"",
            "model = \"script\"\ntemperature = 3.0",
        );
        assert!(parse(&hot).unwrap_err().contains("temperature"));
    }

    #[test]
    fn the_hash_is_the_files_bytes() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_ne!(
            fnv1a64(MINIMAL.as_bytes()),
            fnv1a64(format!("{MINIMAL} ").as_bytes())
        );
    }
}
