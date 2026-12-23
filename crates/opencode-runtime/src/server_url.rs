//! Pure server address parsing for the Add server / Edit server form, without network I/O.

/// `normalizeServerUrl`: trimmed, `http://` when it names no scheme, no trailing slashes.
pub use opencode_kit::servers::key::normalize_server_url as normalize;

/// The parts of an `http(s)` URL this form looks at, borrowed from the input.
struct Parsed<'a> {
    authority: &'a str,
    query: bool,
}

fn parse(value: &str) -> Option<Parsed<'_>> {
    if value.contains('#') || value.chars().any(char::is_whitespace) {
        return None;
    }
    let (scheme, rest) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let uri: http::Uri = value.parse().ok()?;
    let authority_uri = uri.authority()?;
    let (authority, _) = rest.split_at_checked(authority_uri.as_str().len())?;
    Some(Parsed { authority, query: uri.query().is_some() })
}

/// `serverAddress`: an `http(s)` address without credentials, query or fragment, normalized.
pub fn server_address(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.split_once("://").is_some_and(|(scheme, _)| !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    let normalized = normalize(value)?;
    let url = parse(&normalized)?;
    if url.authority.contains('@') || url.query {
        return None;
    }
    Some(normalized)
}
