//! User-facing identity, independent of the crate and compatibility identifiers.

const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    ".",
    env!("CARGO_PKG_VERSION_PATCH"),
);

pub(crate) fn version_label() -> String {
    match option_env!("DBMASTER_RELEASE_BUILD") {
        Some(build) => format!("{VERSION} / Build {build}"),
        None => VERSION.to_owned(),
    }
}

/// Keep release-note acknowledgements tied to the notes actually embedded.
pub(crate) fn notes_revision() -> &'static str {
    if env!("CARGO_PKG_VERSION") == "0.0.0-dev" {
        return "0.0.0-dev";
    }
    option_env!("DBMASTER_RELEASE_BUILD").unwrap_or("dbmaster-start-20261201")
}
