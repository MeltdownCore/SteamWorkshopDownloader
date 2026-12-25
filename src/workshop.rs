//! Workshop link parsing, item metadata lookup, and folder naming.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer};

pub const DETAILS_URL: &str =
    "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";
pub const COLLECTION_URL: &str =
    "https://api.steampowered.com/ISteamRemoteStorage/GetCollectionDetails/v1/";

/// A Workshop input that has been checked locally. `item_id` is the published file ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedInput {
    pub item_id: u64,
    pub from_url: bool,
}

/// Workshop item details needed to download it and label the output folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkshopItem {
    pub id: u64,
    pub app_id: u32,
    pub title: String,
    pub file_size: Option<u64>,
    pub updated_at: Option<u64>,
}

/// Why a Workshop input or metadata lookup could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupErrorKind {
    InvalidInput,
    Network,
    NotFound,
    Collection,
    NotWorkshopItem,
}

#[derive(Debug, Clone)]
pub struct LookupError {
    pub kind: LookupErrorKind,
    pub message: String,
    pub hint: Option<String>,
    pub detail: Option<String>,
}

impl LookupError {
    fn new(kind: LookupErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint: None,
            detail: None,
        }
    }

    fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for LookupError {}

/// Parse a numeric Workshop ID or a Steam Community Workshop item URL.
///
/// Accepted forms:
/// - `454118349`
/// - `https://steamcommunity.com/sharedfiles/filedetails/?id=454118349`
/// - `https://steamcommunity.com/workshop/filedetails/?id=454118349`
/// - the same links without a scheme, with extra query parameters, or in `<...>`.
pub fn parse_input(raw: &str) -> Result<ParsedInput, LookupError> {
    let mut text = raw.trim();
    if text.len() >= 2 && text.starts_with('<') && text.ends_with('>') {
        text = text[1..text.len() - 1].trim();
    }
    if text.is_empty() {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "Paste a Steam Workshop link or item ID.",
        ));
    }

    if text.bytes().all(|b| b.is_ascii_digit()) {
        return parse_numeric_id(text, false);
    }

    let lower = text.to_ascii_lowercase();
    let looks_like_host = lower.starts_with("steamcommunity.com/")
        || lower.starts_with("www.steamcommunity.com/");
    let normalized;
    let candidate = if looks_like_host {
        normalized = format!("https://{text}");
        normalized.as_str()
    } else {
        text
    };

    let url = match url::Url::parse(candidate) {
        Ok(url) => url,
        Err(_) => {
            return Err(LookupError::new(
                LookupErrorKind::InvalidInput,
                "This is not a Steam Workshop link or item ID.",
            )
            .with_hint(
                "Paste a link like https://steamcommunity.com/sharedfiles/filedetails/?id=454118349 or the numeric item ID.",
            ))
        }
    };

    if !matches!(url.scheme(), "http" | "https") {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "This is not a web link to a Steam Workshop item.",
        ));
    }

    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if host != "steamcommunity.com" && host != "www.steamcommunity.com" {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "This link is not from steamcommunity.com.",
        )
        .with_hint("Use a Steam Community Workshop item link or the numeric item ID."));
    }

    let path = url.path().trim_end_matches('/');
    if path != "/sharedfiles/filedetails" && path != "/workshop/filedetails" {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "This Steam link does not point to one Workshop item.",
        )
        .with_hint("Open the item's own page and copy that link, or paste its numeric item ID."));
    }

    let id_text = url
        .query_pairs()
        .find(|(key, _)| key == "id")
        .map(|(_, value)| value.into_owned());
    let Some(id_text) = id_text else {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "The Workshop link has no item ID.",
        )
        .with_hint("A Workshop item link must include ?id= followed by the item ID."));
    };

    if !id_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "The item ID in this link is not a number.",
        ));
    }
    parse_numeric_id(&id_text, true)
}

fn parse_numeric_id(digits: &str, from_url: bool) -> Result<ParsedInput, LookupError> {
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "The Workshop item ID must be a positive number.",
        ));
    }
    if digits.len() > 20 {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "That Workshop item ID is too long.",
        ));
    }
    let item_id = digits.parse::<u64>().map_err(|_| {
        LookupError::new(
            LookupErrorKind::InvalidInput,
            "That Workshop item ID is not valid.",
        )
    })?;
    if item_id == 0 {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "The Workshop item ID must be a positive number.",
        ));
    }
    Ok(ParsedInput { item_id, from_url })
}

/// Make a safe, readable folder name such as `Hawaii (1753134636)`.
pub fn output_folder_name(title: &str, item_id: u64) -> String {
    let mut cleaned = String::new();
    let mut last_was_space = false;
    let mut char_count = 0usize;

    for ch in title.chars() {
        if char_count >= 60 {
            break;
        }
        let bad = ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        let mapped = if bad || ch.is_whitespace() { ' ' } else { ch };
        if mapped == ' ' {
            if last_was_space || cleaned.is_empty() {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        cleaned.push(mapped);
        char_count += 1;
    }

    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']).trim();
    let base = if cleaned.is_empty() { "Workshop item" } else { cleaned };
    format!("{base} ({item_id})")
}

/// Make a one-line title for display in the app.
pub fn display_title(title: &str, item_id: u64) -> String {
    let collapsed = title
        .chars()
        .map(|ch| if ch.is_control() || ch.is_whitespace() { ' ' } else { ch })
        .collect::<String>();
    let collapsed = collapse_spaces(&collapsed);
    if collapsed.is_empty() {
        return format!("Workshop item {item_id}");
    }
    let mut chars = collapsed.chars();
    let limited: String = chars.by_ref().take(90).collect();
    if chars.next().is_some() {
        format!("{}…", limited.trim_end())
    } else {
        limited
    }
}

fn collapse_spaces(text: &str) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        if ch == ' ' {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim_end().to_string()
}

/// Return `parent/base`, or `parent/base (2)`, `parent/base (3)`, ... if it already exists.
pub fn unique_output_dir(parent: &Path, base_name: &str) -> PathBuf {
    let first = parent.join(base_name);
    if !first.exists() {
        return first;
    }
    for n in 2..=9999u32 {
        let candidate = parent.join(format!("{base_name} ({n})"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{base_name} (copy)"))
}

/// Format a file count such as `1 file` or `3 files`.
pub fn file_count(files: u64) -> String {
    if files == 1 {
        "1 file".to_string()
    } else {
        format!("{files} files")
    }
}

/// Format a size for display in the app.
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    let n = bytes as f64;
    if n >= GB {
        format!("{:.2} GB", n / GB)
    } else if n >= MB {
        format!("{:.1} MB", n / MB)
    } else if n >= KB {
        format!("{:.0} KB", n / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Fetch details for one Workshop item from Steam's public Web API.
///
/// This also rejects Workshop collections, which SteamCMD cannot expand.
pub fn lookup_item(
    client: &reqwest::blocking::Client,
    item_id: u64,
) -> Result<WorkshopItem, LookupError> {
    let id_text = item_id.to_string();

    // A collection uses the same URL format as an item. Steam's collection endpoint tells
    // them apart, so check it first and avoid downloading a collection preview by mistake.
    let collection_body = format!("collectioncount=1&publishedfileids[0]={id_text}");
    match client
        .post(COLLECTION_URL)
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(collection_body)
        .send()
    {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(parsed) = resp.json::<CollectionResponse>() {
                if parsed
                    .response
                    .collectiondetails
                    .first()
                    .and_then(|detail| detail.result)
                    == Some(1)
                {
                    return Err(LookupError::new(
                        LookupErrorKind::Collection,
                        "This link is for a Workshop collection, not one item.",
                    )
                    .with_hint(
                        "Open the item you want inside the collection, then paste that item's own link or ID.",
                    ));
                }
            }
        }
        Ok(_) => {}
        Err(_) => {
            // The main lookup below gives the definitive network error if Steam is unreachable.
        }
    }

    let details_body = format!("itemcount=1&publishedfileids[0]={id_text}");
    let response = client
        .post(DETAILS_URL)
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(details_body)
        .send()
        .map_err(|err| {
            LookupError::new(
                LookupErrorKind::Network,
                "Could not reach Steam. Check your internet connection and try again.",
            )
            .with_detail(err.to_string())
        })?;

    let status = response.status();
    if !status.is_success() {
        return Err(LookupError::new(
            LookupErrorKind::Network,
            format!("Steam returned an error (HTTP {}). Try again in a moment.", status.as_u16()),
        ));
    }

    let parsed: DetailsResponse = response.json().map_err(|err| {
        LookupError::new(
            LookupErrorKind::Network,
            "Steam sent an unexpected reply. Try again in a moment.",
        )
        .with_detail(err.to_string())
    })?;

    let Some(detail) = parsed.response.publishedfiledetails.into_iter().next() else {
        return Err(not_found());
    };

    if detail.result != Some(1) {
        return Err(not_found());
    }
    if detail.banned.unwrap_or(0) != 0 {
        return Err(LookupError::new(
            LookupErrorKind::NotFound,
            "This Workshop item is banned or hidden.",
        )
        .with_hint("Only public Workshop items can be downloaded."));
    }

    let app_id = detail
        .consumer_app_id
        .filter(|id| *id != 0)
        .or_else(|| detail.creator_app_id.filter(|id| *id != 0));
    let Some(app_id) = app_id else {
        return Err(LookupError::new(
            LookupErrorKind::NotWorkshopItem,
            "This link is not a Workshop item for a Steam game.",
        )
        .with_hint("Paste a link to a Workshop item page, or its numeric item ID."));
    };

    let raw_title = detail.title.unwrap_or_default();
    let title = display_title(&raw_title, item_id);
    let file_size = detail.file_size.filter(|size| *size > 0);

    Ok(WorkshopItem {
        id: item_id,
        app_id,
        title,
        file_size,
        updated_at: detail.time_updated.filter(|time| *time > 0),
    })
}

fn not_found() -> LookupError {
    LookupError::new(
        LookupErrorKind::NotFound,
        "Steam could not find this Workshop item.",
    )
    .with_hint("Check that the link or ID is correct and that the item is public.")
}

/// Build the HTTP client used for metadata and SteamCMD downloads.
pub fn build_http_client() -> Result<reqwest::blocking::Client, LookupError> {
    reqwest::blocking::Client::builder()
        .user_agent(format!(
            "SteamWorkshopDownloader/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|err| {
            LookupError::new(
                LookupErrorKind::Network,
                "Could not set up the network connection.",
            )
            .with_detail(err.to_string())
        })
}

#[derive(Deserialize)]
struct DetailsResponse {
    response: DetailsEnvelope,
}

#[derive(Deserialize)]
struct DetailsEnvelope {
    #[serde(default)]
    publishedfiledetails: Vec<PublishedFileDetail>,
}

#[derive(Deserialize)]
struct PublishedFileDetail {
    #[serde(default)]
    result: Option<i32>,
    #[serde(default)]
    creator_app_id: Option<u32>,
    #[serde(default)]
    consumer_app_id: Option<u32>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    file_size: Option<u64>,
    #[serde(default)]
    banned: Option<i32>,
    #[serde(default, deserialize_with = "de_opt_u64")]
    time_updated: Option<u64>,
}

fn de_opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error as _;
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Number(n)) => Ok(n.as_u64()),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed.parse::<u64>().map(Some).map_err(D::Error::custom)
            }
        }
        _ => Ok(None),
    }
}

#[derive(Deserialize)]
struct CollectionResponse {
    response: CollectionEnvelope,
}

#[derive(Deserialize)]
struct CollectionEnvelope {
    #[serde(default)]
    collectiondetails: Vec<CollectionDetail>,
}

#[derive(Deserialize)]
struct CollectionDetail {
    #[serde(default)]
    result: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numeric_id() {
        let parsed = parse_input("  454118349 ").unwrap();
        assert_eq!(parsed.item_id, 454118349);
        assert!(!parsed.from_url);
    }

    #[test]
    fn parses_sharedfiles_url_variants() {
        for link in [
            "https://steamcommunity.com/sharedfiles/filedetails/?id=1753134636",
            "https://steamcommunity.com/sharedfiles/filedetails/?id=1753134636&searchtext=map",
            "http://www.steamcommunity.com/sharedfiles/filedetails/?id=1753134636",
            "https://steamcommunity.com/sharedfiles/filedetails/?id=1753134636#comments",
            "steamcommunity.com/sharedfiles/filedetails/?id=1753134636",
            "<https://steamcommunity.com/sharedfiles/filedetails/?id=1753134636>",
        ] {
            let parsed = parse_input(link).unwrap_or_else(|e| panic!("{link}: {e}"));
            assert_eq!(parsed.item_id, 1753134636, "{link}");
            assert!(parsed.from_url, "{link}");
        }
    }

    #[test]
    fn parses_workshop_filedetails_url() {
        let parsed =
            parse_input("https://steamcommunity.com/workshop/filedetails/?id=3268865488").unwrap();
        assert_eq!(parsed.item_id, 3268865488);
    }

    #[test]
    fn rejects_bad_inputs() {
        for bad in [
            "",
            "   ",
            "0",
            "abc",
            "123abc",
            "https://example.com/sharedfiles/filedetails/?id=123",
            "https://steamcommunity.com/sharedfiles/filedetails/?id=abc",
            "https://steamcommunity.com/sharedfiles/filedetails/",
            "https://steamcommunity.com/id/someone/myworkshopfiles/?appid=440",
            "javascript:alert(1)//steamcommunity.com/sharedfiles/filedetails/?id=1",
        ] {
            assert!(parse_input(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn sanitizes_folder_names() {
        assert_eq!(output_folder_name("Hawaii", 1753134636), "Hawaii (1753134636)");
        assert_eq!(
            output_folder_name("  A/B:C*D?E \"F\" <G>|H\\I.  ", 42),
            "A B C D E F G H I (42)"
        );
        assert_eq!(output_folder_name("...", 7), "Workshop item (7)");
        assert_eq!(output_folder_name("Line\nBreak\tTitle", 7), "Line Break Title (7)");
    }

    #[test]
    fn limits_long_folder_titles() {
        let long = "A".repeat(200);
        let name = output_folder_name(&long, 123);
        assert!(name.len() <= 80, "name was {} bytes", name.len());
        assert!(name.ends_with(" (123)"));
    }

    #[test]
    fn unique_output_dir_adds_suffix() {
        let base = std::env::temp_dir().join(format!(
            "wsd-unique-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let first = unique_output_dir(&base, "Map (1)");
        assert_eq!(first.file_name().unwrap(), "Map (1)");
        std::fs::create_dir(&first).unwrap();
        let second = unique_output_dir(&base, "Map (1)");
        assert_eq!(second.file_name().unwrap(), "Map (1) (2)");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(28_337_245), "28.3 MB");
        assert_eq!(format_bytes(1_500_000_000), "1.50 GB");
    }

    #[test]
    fn deserializes_string_and_number_sizes() {
        let from_string: PublishedFileDetail = serde_json::from_str(r#"{"file_size":"1234"}"#).unwrap();
        assert_eq!(from_string.file_size, Some(1234));
        let from_number: PublishedFileDetail = serde_json::from_str(r#"{"file_size":4321}"#).unwrap();
        assert_eq!(from_number.file_size, Some(4321));
        let missing: PublishedFileDetail = serde_json::from_str(r#"{}"#).unwrap();
        assert_eq!(missing.file_size, None);
    }
}
