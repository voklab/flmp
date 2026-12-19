//! Release notes shown in the app, read from the repository's `CHANGELOG.md`.

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

pub struct Release {
    pub version: &'static str,
    pub changes: Vec<&'static str>,
}

/// Every release in `CHANGELOG.md`, newest first.
pub fn releases() -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    for line in CHANGELOG.lines() {
        if let Some(version) = line.strip_prefix("## ") {
            releases.push(Release {
                version: version.trim(),
                changes: Vec::new(),
            });
        } else if let Some(change) = line.strip_prefix("- ")
            && let Some(release) = releases.last_mut()
        {
            release.changes.push(change.trim());
        }
    }
    releases
}

#[cfg(test)]
mod tests {
    use super::releases;

    #[test]
    fn changelog_starts_with_this_version_and_every_release_lists_changes() {
        let releases = releases();
        assert_eq!(
            releases.first().map(|r| r.version),
            Some(env!("CARGO_PKG_VERSION")),
            "add a section for this version to CHANGELOG.md"
        );
        for release in &releases {
            assert!(
                !release.changes.is_empty(),
                "release {} lists no changes",
                release.version
            );
        }
    }
}
