//! What a plugin says of itself: JSON in a section of its own module, so that
//! the module and its description cannot be parted.

use lockstep_types::Value;
use serde::Deserialize;

use crate::limits;
use crate::module::Unfit;

/// The longest name of a plugin or of one of its calls, and the longest
/// version: names are typed on a command line and stand in refusals.
const NAME: usize = 63;
/// The longest words about a plugin, a setting or a call.
const ABOUT: usize = 1 << 10;

/// Where virtax asks a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hook {
    /// It is installed, upgraded, configured or turned on.
    Init,
    /// A worker is chosen for a machine.
    Place,
    /// A change may stand.
    Admit,
    /// Something changed.
    Event,
    /// Somebody called it.
    Call,
}

impl Hook {
    /// Its name in a manifest.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Init => "init",
            Self::Place => "place",
            Self::Admit => "admit",
            Self::Event => "event",
            Self::Call => "call",
        }
    }

    /// Whether a plugin may look for things there, and not only at those it
    /// is told of.
    pub(crate) fn looks_around(self) -> bool {
        !matches!(self, Self::Place)
    }
}

/// A setting an operator may give a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    #[serde(default)]
    pub about: String,
}

/// Whether a call only looks, or may write the plugin's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallKind {
    Query,
    Command,
}

/// A call a plugin answers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub name: String,
    pub kind: CallKind,
    #[serde(default)]
    pub about: String,
}

/// A plugin's manifest. A field nobody knows is refused, so that a typing
/// mistake does not pass quietly.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub abi: u32,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub about: String,
    pub hooks: Vec<Hook>,
    #[serde(default)]
    pub settings: Vec<Setting>,
    #[serde(default)]
    pub calls: Vec<Call>,
}

impl Manifest {
    /// The manifest in `json`, if it is one this build can go by.
    pub(crate) fn read(json: &[u8]) -> Result<Self, Unfit> {
        if json.len() > limits::MANIFEST {
            return Err(refused(format!(
                "it is {} bytes long, and may have {}",
                json.len(),
                limits::MANIFEST
            )));
        }
        let manifest: Self =
            serde_json::from_slice(json).map_err(|error| refused(error.to_string()))?;
        manifest.holds()?;
        Ok(manifest)
    }

    fn holds(&self) -> Result<(), Unfit> {
        if self.abi != lockstep_types::names::ABI {
            return Err(refused(format!(
                "it is of abi {}, and this cluster speaks {}",
                self.abi,
                lockstep_types::names::ABI
            )));
        }
        named("the plugin", &self.name)?;
        if self.version.is_empty() || self.version.len() > NAME {
            return Err(refused(format!("the version has 1 to {NAME} characters")));
        }
        said("the plugin", &self.about)?;
        if self.hooks.is_empty() {
            return Err(refused(String::from("it names no hook")));
        }
        for (at, hook) in self.hooks.iter().enumerate() {
            if self.hooks[..at].contains(hook) {
                return Err(refused(format!("it names the hook {} twice", hook.name())));
            }
        }
        for (at, setting) in self.settings.iter().enumerate() {
            if setting.key.is_empty() || setting.key.len() > limits::SETTING_KEY {
                return Err(refused(format!(
                    "a setting's key has 1 to {} bytes",
                    limits::SETTING_KEY
                )));
            }
            if self.settings[..at]
                .iter()
                .any(|other| other.key == setting.key)
            {
                return Err(refused(format!(
                    "it names the setting {} twice",
                    setting.key
                )));
            }
            said(&format!("the setting {}", setting.key), &setting.about)?;
        }
        for (at, call) in self.calls.iter().enumerate() {
            named("a call", &call.name)?;
            if self.calls[..at].iter().any(|other| other.name == call.name) {
                return Err(refused(format!("it names the call {} twice", call.name)));
            }
            said(&format!("the call {}", call.name), &call.about)?;
        }
        if self.calls.is_empty() == self.hooks.contains(&Hook::Call) {
            return Err(refused(String::from(
                "it names calls exactly when it names the hook call",
            )));
        }
        Ok(())
    }
}

/// Whether `value` may be the setting `key`: what an install and a change of
/// settings both ask.
///
/// # Errors
///
/// Which of the two is too long, in words.
pub fn setting_fits(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > limits::SETTING_KEY {
        return Err(format!(
            "a setting's key has 1 to {} bytes",
            limits::SETTING_KEY
        ));
    }
    if value.len() > limits::SETTING_VALUE {
        return Err(format!(
            "the setting {key} is {} bytes long, and may have {}",
            value.len(),
            limits::SETTING_VALUE
        ));
    }
    Ok(())
}

/// Whether a plugin may be called with `args`, each a name and a value.
///
/// # Errors
///
/// What is wrong with them, in words.
pub fn args_fit(args: &[Value]) -> Result<(), String> {
    let mut bytes = 0_usize;
    for (at, Value { name, value }) in args.iter().enumerate() {
        if name.is_empty() || name.len() > limits::ARG_NAME {
            return Err(format!(
                "an argument's name has 1 to {} bytes",
                limits::ARG_NAME
            ));
        }
        if args[..at.min(limits::ARGS)]
            .iter()
            .any(|other| other.name == *name)
        {
            return Err(format!("the argument {name} is there twice"));
        }
        bytes = bytes.saturating_add(name.len()).saturating_add(value.len());
    }
    if args.len() > limits::ARGS || bytes > limits::ARGS_BYTES {
        return Err(format!(
            "a call has at most {} arguments, with {} bytes together",
            limits::ARGS,
            limits::ARGS_BYTES
        ));
    }
    Ok(())
}

fn named(what: &str, name: &str) -> Result<(), Unfit> {
    let letters = |letter: char| letter.is_ascii_lowercase() || letter.is_ascii_digit();
    let fits = name.len() <= NAME
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.ends_with(letters)
        && name.chars().all(|letter| letters(letter) || letter == '-');
    match fits {
        true => Ok(()),
        false => Err(refused(format!(
            "the name of {what} is up to {NAME} small letters, digits and dashes, from a letter to a letter or a digit"
        ))),
    }
}

fn said(of: &str, about: &str) -> Result<(), Unfit> {
    match about.len() <= ABOUT {
        true => Ok(()),
        false => Err(refused(format!(
            "what it says about {of} is longer than {ABOUT} bytes"
        ))),
    }
}

fn refused(why: String) -> Unfit {
    Unfit::Refused(format!("its manifest cannot be used: {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: &str = r#"{
        "abi": 1,
        "name": "near-2",
        "version": "0.1.0",
        "about": "Puts a machine beside the memory it shares",
        "hooks": ["place"],
        "settings": [{ "key": "full_at", "about": "When a worker is full" }]
    }"#;

    fn why(json: &str) -> String {
        match Manifest::read(json.as_bytes()) {
            Err(Unfit::Refused(why)) => why,
            other => panic!("{json} should be refused, and is {other:?}"),
        }
    }

    #[test]
    fn a_whole_manifest_is_read() {
        let manifest = Manifest::read(WHOLE.as_bytes()).expect("a manifest");
        assert_eq!(manifest.name, "near-2");
        assert_eq!(manifest.hooks, [Hook::Place]);
        assert_eq!(manifest.settings[0].key, "full_at");
        assert!(manifest.calls.is_empty());
    }

    #[test]
    fn a_typing_mistake_does_not_pass_quietly() {
        assert!(why(&WHOLE.replace("\"about\": \"When", "\"abuot\": \"When")).contains("abuot"));
        assert!(why(&WHOLE.replace("\"settings\"", "\"setting\"")).contains("setting"));
        assert!(why(&WHOLE.replace("\"place\"", "\"plaec\"")).contains("plaec"));
        assert!(why("{").contains("manifest"));
        assert!(why("").contains("manifest"));
    }

    #[test]
    fn what_a_manifest_says_is_bounded() {
        assert!(why(&WHOLE.replace("\"abi\": 1", "\"abi\": 2")).contains("abi 2"));
        for name in [
            "", "Near", "near_", "-near", "near-", "2near", "ne ar", "né",
        ] {
            let name = WHOLE.replace("near-2", name);
            assert!(why(&name).contains("the name of the plugin"), "{name}");
        }
        assert!(why(&WHOLE.replace("near-2", &"n".repeat(64))).contains("the name"));
        assert!(why(&WHOLE.replace("0.1.0", "")).contains("version"));
        assert!(why(&WHOLE.replace("full_at", "")).contains("key"));
        assert!(why(&WHOLE.replace("[\"place\"]", "[]")).contains("no hook"));
        assert!(why(&WHOLE.replace("[\"place\"]", "[\"place\", \"place\"]")).contains("twice"));
        assert!(why(&WHOLE.replace("Puts", &"P".repeat(2000))).contains("longer"));
        let long = format!("{WHOLE}{}", " ".repeat(limits::MANIFEST));
        assert!(why(&long).contains("bytes long"));
    }

    #[test]
    fn a_plugin_that_is_called_says_what_for() {
        let calls = |hooks: &str, calls: &str| {
            WHOLE.replace("[\"place\"],", &format!("[{hooks}], \"calls\": [{calls}],"))
        };
        let usage = r#"{ "name": "usage", "kind": "query", "about": "What each used" }"#;
        let forget = r#"{ "name": "forget", "kind": "command" }"#;
        let both = calls("\"event\", \"call\"", &format!("{usage}, {forget}"));
        let manifest = Manifest::read(both.as_bytes()).expect("a manifest");
        assert_eq!(manifest.hooks, [Hook::Event, Hook::Call]);
        let said: Vec<_> = manifest
            .calls
            .iter()
            .map(|call| (call.name.as_str(), call.kind, call.about.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("usage", CallKind::Query, "What each used"),
                ("forget", CallKind::Command, "")
            ]
        );
        for (hooks, named) in [("\"call\"", ""), ("\"place\"", usage)] {
            assert!(why(&calls(hooks, named)).contains("exactly when"));
        }
        assert!(why(&calls("\"call\"", &format!("{usage}, {usage}"))).contains("twice"));
        assert!(why(&calls("\"call\"", &usage.replace("query", "look"))).contains("look"));
        assert!(why(&calls("\"call\"", &usage.replace("usage", "Usage"))).contains("the name"));
        assert!(
            why(&calls(
                "\"call\"",
                &usage.replace("What", &"W".repeat(2000))
            ))
            .contains("longer")
        );
    }

    #[test]
    fn the_arguments_of_a_call_are_bounded() {
        let value = |name: &str, value: &str| Value {
            name: String::from(name),
            value: String::from(value),
        };
        let fits = |args: &[Value]| args_fit(args);
        assert_eq!(fits(&[]), Ok(()));
        assert_eq!(fits(&[value("team", ""), value("from", "a b\n")]), Ok(()));
        let why = |args: &[Value]| fits(args).expect_err("it does not fit");
        assert!(why(&[value("", "x")]).contains("name"));
        assert!(why(&[value(&"n".repeat(257), "x")]).contains("name"));
        assert!(
            why(&[value("a", "1"), value("b", "2"), value("a", "3")]).contains("a is there twice")
        );
        let many: Vec<Value> = (0..65).map(|at| value(&format!("a{at}"), "")).collect();
        assert_eq!(fits(&many[..64]), Ok(()));
        assert!(why(&many).contains("at most 64"));
        assert_eq!(fits(&[value("a", &"x".repeat((64 << 10) - 1))]), Ok(()));
        assert!(why(&[value("a", &"x".repeat(64 << 10))]).contains("65536 bytes"));
    }
}
