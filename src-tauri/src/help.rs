//! The troubleshooting page has an entry for every error code and every
//! server state that needs the person (DOCS.md §6, ADR-0054). The app links
//! to `guides/troubleshooting#error-<code>` and `#state-<status>`, the code
//! in kebab case; these tests keep the page honest as the code grows.

#[cfg(test)]
mod tests {
    use crate::dto::{ErrorCode, ServerStatus};
    use ts_rs::TS;

    const PAGE: &str = include_str!("../../docs/content/2.guides/99.troubleshooting.md");

    /// States the server card links to help for: the ones that need the
    /// person, or explain why a server does not serve.
    const HELPED: [&str; 6] = [
        "unreachable",
        "failed",
        "degraded",
        "needsAuth",
        "authBlocked",
        "needsUnlock",
    ];
    /// States that explain themselves.
    const PLAIN: [&str; 6] = [
        "disabled", "stopped", "probing", "starting", "ready", "stopping",
    ];

    /// Every variant's wire name, read from the type itself: a new variant
    /// shows up here without anyone listing it.
    fn names<T: TS>() -> Vec<String> {
        T::inline(&ts_rs::Config::default())
            .split('|')
            .map(|n| n.trim().trim_matches('"').to_owned())
            .collect()
    }

    /// `needsAuth` → `needs-auth`, as the app's `helpAnchor` does.
    fn kebab(name: &str) -> String {
        let mut out = String::new();
        for c in name.chars() {
            if c.is_ascii_uppercase() {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    }

    /// The anchors of the page's headings, as the docs renderer makes them.
    fn anchors() -> Vec<String> {
        PAGE.lines()
            .filter_map(|line| line.strip_prefix("### ").or(line.strip_prefix("## ")))
            .map(|heading| {
                let mut slug = String::new();
                for c in heading.to_lowercase().chars() {
                    if c.is_alphanumeric() {
                        slug.push(c);
                    } else if c == ' ' || c == '-' {
                        slug.push('-');
                    }
                }
                slug
            })
            .collect()
    }

    #[test]
    fn every_error_code_has_a_troubleshooting_entry() {
        let codes = names::<ErrorCode>();
        assert!(codes.contains(&"hubStopped".to_owned()), "{codes:?}");
        let anchors = anchors();
        let missing: Vec<String> = codes
            .iter()
            .map(|code| format!("error-{}", kebab(code)))
            .filter(|anchor| !anchors.contains(anchor))
            .collect();
        assert!(
            missing.is_empty(),
            "docs/content/2.guides/99.troubleshooting.md needs a heading for {missing:?}, \
             such as \"### Error: hub stopped\""
        );
    }

    #[test]
    fn every_state_that_needs_the_person_has_a_troubleshooting_entry() {
        let statuses = names::<ServerStatus>();
        let unsorted: Vec<&String> = statuses
            .iter()
            .filter(|s| !HELPED.contains(&s.as_str()) && !PLAIN.contains(&s.as_str()))
            .collect();
        assert!(
            unsorted.is_empty(),
            "decide whether {unsorted:?} needs a troubleshooting entry (HELPED) or not (PLAIN)"
        );
        let anchors = anchors();
        let missing: Vec<String> = HELPED
            .iter()
            .map(|status| format!("state-{}", kebab(status)))
            .filter(|anchor| !anchors.contains(anchor))
            .collect();
        assert!(
            missing.is_empty(),
            "docs/content/2.guides/99.troubleshooting.md needs a heading for {missing:?}, \
             such as \"### State: needs auth\""
        );
    }
}
