//! Connection settings for one Excel workbook in OneDrive or SharePoint,
//! read through Microsoft Graph. (DB-049)
//!
//! ```ini
//! [q3]
//! type = excelonline
//! path = /Reports/Q3.xlsx       ; a workbook in your own OneDrive
//! ; or: drive = <drive id> with item = <item id>
//! ; or: site = <site id> with item = <item id>, or with path = /Reports/Q3.xlsx
//! ;     (from the root of the site's document library, so without /Shared Documents)
//! header = on                   ; optional: `off` names columns A, B, C ...
//! pin = Summary, Detail         ; optional worksheet names to list
//! ; host = https://graph.microsoft.us   for a national cloud
//! ```
//!
//! The token comes from `GRAPH_TOKEN` or `az`, never from here.

use super::{Kind, Section, SslMode, TlsTrust, optional_bool, parse_pins, parse_sslmode};

/// Where the workbook is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Workbook {
    /// A path in the signed-in user's OneDrive, such as `/Reports/Q3.xlsx`.
    OneDrive { path: String },
    /// An item in a drive, by ids.
    Drive { drive: String, item: String },
    /// A path in a SharePoint site's default document library, from the
    /// library's root (such as `/Reports/Q3.xlsx`).
    SitePath { site: String, path: String },
    /// An item in a SharePoint site's default document library.
    SiteItem { site: String, item: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcelOnline {
    pub workbook: Workbook,
    /// Whether the first row of a range names the columns (the default).
    pub header: bool,
    /// Microsoft Graph's origin, when not the public cloud's.
    pub host: Option<String>,
    pub sslmode: Option<SslMode>,
    pub trust_server_certificate: bool,
    /// The CA file and server name to check the server against. (DB-039)
    pub tls: TlsTrust,
    /// Worksheet names to list instead of all of them.
    pub pins: Vec<String>,
}

pub(super) fn connection(section: &Section) -> Result<Kind, String> {
    let name = &section.name;
    let setting = |key: &str| section.get(key).filter(|v| !v.is_empty()).map(str::to_string);
    if ["token", "access_token", "client_secret", "password", "key", "api_key"]
        .iter()
        .any(|key| setting(key).is_some())
    {
        return Err(format!(
            "connection [{name}] must not store secrets in connections.ini; use GRAPH_TOKEN or `az login`"
        ));
    }
    let fail = |e: String| format!("connection [{name}]: {e}");
    let workbook = match (setting("site"), setting("drive"), setting("item"), setting("path")) {
        (None, None, None, Some(path)) => Workbook::OneDrive {
            path: check_path(&path).map_err(fail)?,
        },
        (None, Some(drive), Some(item), None) => Workbook::Drive {
            drive: check_id("drive", &drive).map_err(fail)?,
            item: check_id("item", &item).map_err(fail)?,
        },
        (Some(site), None, None, Some(path)) => Workbook::SitePath {
            site: check_site(&site).map_err(fail)?,
            path: check_path(&path).map_err(fail)?,
        },
        (Some(site), None, Some(item), None) => Workbook::SiteItem {
            site: check_site(&site).map_err(fail)?,
            item: check_id("item", &item).map_err(fail)?,
        },
        _ => {
            return Err(format!(
                "connection [{name}] needs one workbook: `path` (in your OneDrive), `drive` with `item`, or `site` with `path` or `item`"
            ));
        }
    };
    Ok(Kind::ExcelOnline(ExcelOnline {
        workbook,
        header: optional_bool(section, "header")?.unwrap_or(true),
        host: setting("host"),
        sslmode: parse_sslmode(name, setting("sslmode"))?,
        trust_server_certificate: optional_bool(section, "trust_server_certificate")?.unwrap_or(false),
        tls: super::tls_trust(section)?,
        pins: parse_pins(section.get("pin")),
    }))
}

/// A drive or item id: letters, digits and `! - _ .` (OneDrive's ids hold a
/// `!`), since it becomes one segment of a URL path.
fn check_id(what: &str, id: &str) -> Result<String, String> {
    let valid = !id.is_empty()
        && id.len() <= 256
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'!' | b'-' | b'_' | b'.'));
    if valid {
        Ok(id.to_string())
    } else {
        Err(format!("`{id}` is not a {what} id"))
    }
}

/// A site id as Graph gives it: `host,collection guid,site guid`.
fn check_site(site: &str) -> Result<String, String> {
    let valid = !site.is_empty()
        && site.len() <= 256
        && !site.starts_with('.')
        && site
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b','));
    if valid {
        Ok(site.to_string())
    } else {
        Err(format!(
            "`{site}` is not a site id (such as contoso.sharepoint.com,<collection id>,<site id>)"
        ))
    }
}

/// A workbook path such as `/Reports/Q3.xlsx`: each name plain enough to
/// stay one segment of Graph's `root:/path:` form, with no `..`.
fn check_path(path: &str) -> Result<String, String> {
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    for segment in path[1..].split('/') {
        let plain = !segment.is_empty()
            && segment != "."
            && segment != ".."
            && !segment
                .chars()
                .any(|c| c.is_control() || matches!(c, ':' | '?' | '#' | '%' | '\\' | '\u{2028}' | '\u{2029}'));
        if !plain {
            return Err(format!("`{path}` is not a workbook path (such as /Reports/Q3.xlsx)"));
        }
    }
    Ok(path)
}
