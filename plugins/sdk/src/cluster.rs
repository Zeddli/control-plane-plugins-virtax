//! What a plugin may ask of the cluster.

use alloc::string::String;

/// The cluster a hook is asked in. It is asked in the middle of a change, so
/// everything it answers is the same on every node.
#[derive(Debug, Default)]
pub struct Cluster {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) settings: std::collections::BTreeMap<String, String>,
}

impl Cluster {
    /// The plugin's own setting `key`, as an operator gave it.
    #[must_use]
    pub fn setting(&self, key: &str) -> Setting {
        Setting(self.read(key))
    }

    #[cfg(target_arch = "wasm32")]
    #[expect(
        clippy::unused_self,
        reason = "whom it asks is the host, and only a hook has a cluster to ask"
    )]
    fn read(&self, key: &str) -> Option<String> {
        crate::module::setting(key)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read(&self, key: &str) -> Option<String> {
        self.settings.get(key).cloned()
    }
}

/// A setting: what an operator wrote, if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting(Option<String>);

impl Setting {
    /// It as it was written.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.0.as_deref()
    }

    /// It as a whole number: none when it is not set, or is no such number.
    #[must_use]
    pub fn number(&self) -> Option<u64> {
        self.text()?.trim().parse().ok()
    }

    /// It as a percentage, `85` and `85%` alike.
    #[must_use]
    pub fn percent(&self) -> Option<u64> {
        let text = self.text()?.trim();
        text.strip_suffix('%')
            .unwrap_or(text)
            .trim_end()
            .parse()
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_read_as_what_it_is_asked_for() {
        let setting = |text: &str| Setting(Some(String::from(text)));
        assert_eq!(setting("85").percent(), Some(85));
        assert_eq!(setting(" 85 % ").percent(), Some(85));
        assert_eq!(setting("lots").percent(), None);
        assert_eq!(setting("-5").percent(), None);
        assert_eq!(setting("0.5").percent(), None);
        assert_eq!(setting("85%").number(), None);
        assert_eq!(setting(" 12 ").number(), Some(12));
        assert_eq!(Setting(None).percent(), None);
        assert_eq!(Setting(None).text(), None);
    }
}
