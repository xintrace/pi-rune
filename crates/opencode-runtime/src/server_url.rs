//! Pure server address parsing for the Add server / Edit server form, without network I/O.

/// `normalizeServerUrl`: trimmed, `http://` when it names no scheme, no trailing slashes.
pub use opencode_kit::servers::key::normalize_server_url as normalize;

/// The parts of an `http(s)` URL this form looks at, borrowed from the input.
struct Parsed<'a> {
    scheme: &'static str,
    authority: &'a str,
    host: &'a str,
    port: Option<u16>,
    path: &'a str,
    query: bool,
}

fn authority_host(authority: &str) -> &str {
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, rest)| rest);
    if host_port.starts_with('[') {
        host_port.find(']').map_or(host_port, |i| &host_port[..=i])
    } else {
        host_port.split_once(':').map_or(host_port, |(host, _)| host)
    }
}

fn parse(value: &str) -> Option<Parsed<'_>> {
    if value.contains('#') || value.chars().any(char::is_whitespace) {
        return None;
    }
    let (raw_scheme, rest) = value.split_once("://")?;
    let scheme = if raw_scheme.eq_ignore_ascii_case("http") {
        "http"
    } else if raw_scheme.eq_ignore_ascii_case("https") {
        "https"
    } else {
        return None;
    };
    let uri: http::Uri = value.parse().ok()?;
    let authority_uri = uri.authority()?;
    let (authority, path_and_query) = rest.split_at_checked(authority_uri.as_str().len())?;
    let raw_path = path_and_query.split_once('?').map_or(path_and_query, |(p, _)| p);
    let path = if raw_path.is_empty() { "/" } else { raw_path };
    Some(Parsed {
        scheme,
        authority,
        host: authority_host(authority),
        port: authority_uri.port_u16(),
        path,
        query: uri.query().is_some(),
    })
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
