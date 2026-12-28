use semver::Version;

// The Windows build and the updater must agree on which tags fit FILEVERSION.
pub(crate) fn stable_version(tag: &str) -> Option<Version> {
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    let parts = [version.major, version.minor, version.patch];
    (version.pre.is_empty()
        && version.build.is_empty()
        && parts.into_iter().all(|n| u16::try_from(n).is_ok()))
    .then_some(version)
}
