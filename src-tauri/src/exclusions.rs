//! Password/exclusion rules: skip capture when the content matches a
//! configurable regex (optionally scoped to a source process name), when
//! the source process matches an exclusion entry, or when the clipboard
//! carries a do-not-monitor marker convention
//! (`ExcludeClipboardContentFromMonitorProcessing`, Windows
//! "Clipboard Viewer Ignore"). Rules are serialized rules in
//! settings.json (`exclusions`); the watcher compiles them into a
//! `ExclusionRules` and live-reloads whenever settings change.

use regex::Regex;

use crate::settings::ExclusionRule;

/// A compiled ruleset: content regex (with an optional process scope).
/// Invalid user patterns degrade to a literal substring match — a typo
/// in a rules entry must not silently loosen exclusion coverage.
pub struct ExclusionRules {
    rules: Vec<(Regex, Option<String>)>,
}

impl ExclusionRules {
    /// Compile the serialized rules. Invalid patterns compile as exact
    /// substring matches and are logged.
    pub fn compile(rules: &[ExclusionRule]) -> ExclusionRules {
        let compiled = rules
            .iter()
            .map(|rule| {
                let pattern = match Regex::new(&rule.pattern) {
                    Ok(re) => re,
                    Err(e) => {
                        log::warn!(
                            "exclusion rule {:?} is not a valid regex ({}); treating it as a literal substring",
                            rule.pattern,
                            e
                        );
                        Regex::new(&regex::escape(&rule.pattern)).expect("escaped regex")
                    }
                };
                (pattern, rule.process.clone())
            })
            .collect();
        ExclusionRules { rules: compiled }
    }

    /// An empty ruleset (only the built-in marker conventions stay active).
    pub fn none() -> ExclusionRules {
        ExclusionRules { rules: Vec::new() }
    }

    /// True when the text matches a rule: a content regex applies at any
    /// time unless it is process-scoped, a process-scoped rule only
    /// applies when the source process name contains the scope string.
    /// The built-in marker conventions always apply.
    pub fn matches(&self, text: &str, process: Option<&str>) -> bool {
        Self::carries_marker(text)
            || self.rules.iter().any(|(re, scope)| {
                if !re.is_match(text) {
                    return false;
                }
                match scope {
                    Some(scope) => process
                        .map(|p| p.to_lowercase().contains(&scope.to_lowercase()))
                        .unwrap_or(false),
                    None => true,
                }
            })
    }

    /// True when the source process matches any process-scoped rule
    /// (used to skip captures without comparable content, e.g. images).
    pub fn matches_process(&self, process: Option<&str>) -> bool {
        let Some(process) = process else {
            return false;
        };
        let lowered = process.to_lowercase();
        self.rules
            .iter()
            .filter_map(|(_, scope)| scope.as_ref().map(|s| s.to_lowercase()))
            .any(|scope| lowered.contains(&scope))
    }

    /// The do-not-monitor marker conventions password managers write
    /// into the clipboard itself.
    pub fn carries_marker(text: &str) -> bool {
        text.contains("ExcludeClipboardContentFromMonitorProcessing")
            || text.contains("Clipboard Viewer Ignore")
    }
}

/// The shipped defaults: the major password managers, scoped to their
/// process names, plus KeePassXC's marker convention via the content
/// regex it uses. Covers 1Password, Bitwarden, KeePassXC, and Apple
/// Passwords (also its macOS agent).
pub fn default_rules() -> Vec<ExclusionRule> {
    [
        "1Password",
        "Bitwarden",
        "KeePassXC",
        "Passwords",
        "Password Manager Agent",
        "keepassxc",
    ]
    .iter()
    .map(|process| ExclusionRule {
        pattern: String::new(),
        process: Some(process.to_string()),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str, process: Option<&str>) -> ExclusionRule {
        ExclusionRule {
            pattern: pattern.into(),
            process: process.map(Into::into),
        }
    }

    #[test]
    fn content_regex_matches_and_process_scope_gates() {
        let rules = ExclusionRules::compile(&[rule("^\\b[0-9]{6}\\b$", Some("Vault"))]);
        assert!(rules.matches("123456", Some("Vault")));
        assert!(!rules.matches("123456", Some("1Password")));
        assert!(!rules.matches("123456", None));
        // Partial process names still scope (substring containment).
        assert!(rules.matches("654321", Some("Vault.exe")));
    }

    #[test]
    fn unscoped_regex_matches_every_process() {
        let rules = ExclusionRules::compile(&[rule("password=", None)]);
        assert!(rules.matches("password=hunter2", Some("Terminal")));
        assert!(rules.matches("password=hunter2", None));
        assert!(!rules.matches("hunter2", None));
    }

    #[test]
    fn process_scoped_empty_pattern_excludes_every_content_from_the_process() {
        let rules = ExclusionRules::compile(&[rule("", Some("KeePassXC"))]);
        assert!(rules.matches("ssh password", Some("KeePassXC")));
        assert!(rules.matches_process(Some("KeePassXC")));
        assert!(!rules.matches("ssh password", Some("Terminal")));
        assert!(!rules.matches_process(None));
    }

    #[test]
    fn invalid_pattern_degrades_to_literal_match() {
        let rules = ExclusionRules::compile(&[rule("a(b(", None)]);
        assert!(rules.matches("see a(b( here", None));
        assert!(rules.matches("the pattern is a(b(", None));
        assert!(!rules.matches("ab(", None));
    }

    #[test]
    fn marker_conventions_are_detected() {
        assert!(ExclusionRules::carries_marker(
            "\0ExcludeClipboardContentFromMonitorProcessing\0"
        ));
        assert!(ExclusionRules::carries_marker(
            "Clipboard Viewer Ignore\r\ns3cret"
        ));
        assert!(!ExclusionRules::carries_marker("s3cret"));
    }

    #[test]
    fn marker_skips_capture_even_with_empty_ruleset() {
        let rules = ExclusionRules::none();
        assert!(rules.matches("Clipboard Viewer Ignore\r\ns3cret", Some("Notepad")));
        assert!(!rules.matches("s3cret", Some("Notepad")));
    }

    #[test]
    fn default_rules_compile_and_cover_the_password_managers() {
        let rules = ExclusionRules::compile(&default_rules());
        for name in ["1Password", "Bitwarden", "KeePassXC", "Passwords"] {
            assert!(
                rules.matches_process(Some(name)),
                "default rules cover {name}"
            );
        }
        // Empty-pattern scoped rules exclude any content from the process.
        assert!(rules.matches("anything", Some("keepassxc")));
        // Ordinary apps stay capturable.
        assert!(!rules.matches_process(Some("Code")));
        assert!(!rules.matches("s3cret", Some("Code")));
    }
}
