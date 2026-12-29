//! What a hook that is asked for leave answers.

use alloc::string::String;

/// Whether a change may stand, or a plugin can go by its settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// It may not, and why, in words for whoever asked for it: they are told
    /// the plugin's name and these. [`refuse!`](crate::refuse) writes them.
    Refuse(String),
}

impl Verdict {
    /// The verdict as virtax reads it. Words that are longer than it takes
    /// are cut.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn told(self) -> lockstep_types::Verdict {
        /// As many bytes as virtax takes (`lockstep_host::limits::REFUSAL`).
        const MOST: usize = 1 << 10;
        lockstep_types::Verdict {
            refused: match self {
                Self::Allow => None,
                Self::Refuse(mut why) => {
                    why.truncate(why.floor_char_boundary(MOST));
                    Some(why)
                }
            },
        }
    }
}

/// Refuses, in the words that follow, written as for `format!`.
#[macro_export]
macro_rules! refuse {
    ($($words:tt)*) => {
        $crate::Verdict::Refuse($crate::made::format!($($words)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_that_are_too_long_are_cut_where_a_letter_ends() {
        assert_eq!(Verdict::Allow.told().refused, None);
        let team = "blue";
        let refused = refuse!("team {team} has {}", 3).told().refused;
        assert_eq!(refused.as_deref(), Some("team blue has 3"));
        let long = Verdict::Refuse("é".repeat(2000)).told().refused;
        assert_eq!(long, Some("é".repeat(512)));
        let long = Verdict::Refuse(format!("a{}", "é".repeat(2000)))
            .told()
            .refused;
        assert_eq!(long.map(|words| words.len()), Some(1023));
    }
}
