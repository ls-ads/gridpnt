//! Document URIs: the file name and extension behind `file:///...`, so a
//! document's language can follow its extension (EDIT-006); and the
//! `gridpnt://catalog/...` URIs that name catalog objects, which have no
//! file of their own (EDIT-010).
//!
//! Editors percent-encode URIs, and on Windows they also encode the drive's
//! colon (`file:///c%3A/Users/...`), so the path is decoded before use.

/// How a catalog object's URI starts: the connection's name and the
/// object's path follow, each part percent-encoded.
const CATALOG: &str = "gridpnt://catalog/";

/// The URI of the object at `path` in `connection`'s catalog, which
/// workspace symbols give as its location for an editor plugin to open.
pub fn catalog_uri(connection: &str, path: &[String]) -> String {
    let encode = |part: &str| {
        part.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let mut uri = format!("{CATALOG}{}", encode(connection));
    for part in path {
        uri.push('/');
        uri.push_str(&encode(part));
    }
    uri
}

/// The connection and path a catalog URI names: `catalog_uri` undone.
pub fn catalog_path(uri: &str) -> Option<(String, Vec<String>)> {
    let mut parts = uri
        .strip_prefix(CATALOG)?
        .split('/')
        .filter(|part| !part.is_empty())
        .map(decode);
    let connection = parts.next()?;
    Some((connection, parts.collect()))
}

/// The decoded path of a URI: `/home/me/q.sql` for `file:///home/me/q.sql`,
/// `C:/Users/me/q.sql` for `file:///C:/Users/me/q.sql`, and the opaque part
/// of other schemes (`Untitled-1` for `untitled:Untitled-1`).
pub fn path(uri: &str) -> String {
    let rest = match uri.split_once(':') {
        Some((scheme, rest)) if is_scheme(scheme) => rest,
        _ => uri,
    };
    // Drop a query or fragment; neither names the file.
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    // `//host/path`: an empty host is this machine, any other a UNC share.
    let path = match rest.strip_prefix("//") {
        Some(after) if after.starts_with('/') => after,
        _ => rest,
    };
    let decoded = decode(path);
    // `/C:/Users` is a Windows drive path; the leading slash is URI syntax.
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        decoded[1..].to_string()
    } else {
        decoded
    }
}

/// The last part of the path, such as `q.sql`.
pub fn file_name(uri: &str) -> String {
    let path = path(uri);
    path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string()
}

/// The file name's extension, lower case and without the dot.
pub fn extension(uri: &str) -> Option<String> {
    let name = file_name(uri);
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() || extension.is_empty() {
        return None;
    }
    Some(extension.to_ascii_lowercase())
}

fn is_scheme(text: &str) -> bool {
    // A single letter is a Windows drive written without a scheme.
    text.len() > 1
        && text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Undo percent-encoding. Bytes that do not form UTF-8 are replaced, which
/// only matters for display.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_and_windows_file_uris_decode_to_paths() {
        assert_eq!(path("file:///home/me/q.sql"), "/home/me/q.sql");
        assert_eq!(path("file:///C:/Users/me/q.sql"), "C:/Users/me/q.sql");
        // VS Code lower-cases the drive and encodes its colon.
        assert_eq!(
            path("file:///c%3A/Users/Me/My%20Queries/q.kql"),
            "c:/Users/Me/My Queries/q.kql"
        );
        assert_eq!(path("file://server/share/q.sql"), "//server/share/q.sql");
        assert_eq!(path("untitled:Untitled-1"), "Untitled-1");
        assert_eq!(path("file:///tmp/a.sql?x=1#top"), "/tmp/a.sql");
    }

    #[test]
    fn extensions_are_lower_case_and_need_a_name_before_the_dot() {
        assert_eq!(extension("file:///c%3A/q/Orders.CYPHER").as_deref(), Some("cypher"));
        assert_eq!(extension("file:///home/me/%C3%A9t%C3%A9.rq").as_deref(), Some("rq"));
        assert_eq!(file_name("file:///home/me/%C3%A9t%C3%A9.rq"), "été.rq");
        assert_eq!(extension("file:///home/me/.sql"), None);
        assert_eq!(extension("file:///home/me/notes"), None);
        assert_eq!(extension("untitled:Untitled-1"), None);
    }

    #[test]
    fn catalog_uris_name_a_connection_and_a_path_and_decode_back() {
        let path = vec!["main".to_string(), "Sales / EU".to_string(), "été".to_string()];
        let uri = catalog_uri("night shift", &path);
        assert_eq!(
            uri,
            "gridpnt://catalog/night%20shift/main/Sales%20%2F%20EU/%C3%A9t%C3%A9"
        );
        assert_eq!(catalog_path(&uri), Some(("night shift".to_string(), path)));
        assert_eq!(
            catalog_path("gridpnt://catalog/work"),
            Some(("work".into(), Vec::new()))
        );
        assert_eq!(catalog_path("gridpnt://catalog/"), None);
        assert_eq!(catalog_path("file:///work/main"), None);
    }
}
