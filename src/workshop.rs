//! Workshop link parsing, item metadata lookup, and folder naming.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer};

pub const DETAILS_URL: &str =
    "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";
pub const COLLECTION_URL: &str =
    "https://api.steampowered.com/ISteamRemoteStorage/GetCollectionDetails/v1/";

/// Most links or IDs that one paste may hold.
pub const MAX_INPUTS: usize = 100;
/// Most items one download run may hold. Larger collections are cut at this point.
pub const MAX_PLAN_ITEMS: usize = 200;
/// How deep nested collections are followed.
const MAX_COLLECTION_DEPTH: usize = 4;
/// Items per `GetPublishedFileDetails` request.
const DETAILS_BATCH: usize = 50;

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

/// A Workshop collection that was found in the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionInfo {
    pub id: u64,
    pub title: String,
    /// Number of items this collection added to the plan.
    pub item_count: usize,
}

/// Everything a raw input text will download: items in order, plus the collections found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPlan {
    pub items: Vec<WorkshopItem>,
    pub collections: Vec<CollectionInfo>,
    /// Collection entries that are not in the plan: hidden, removed, or past the item limit.
    pub skipped: usize,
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

    lookup_item_details(client, item_id)
}

/// Fetch the details of one item. The caller already knows the ID is not a collection.
fn lookup_item_details(
    client: &reqwest::blocking::Client,
    item_id: u64,
) -> Result<WorkshopItem, LookupError> {
    let id_text = item_id.to_string();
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

#[derive(Debug, Clone, Deserialize)]
struct PublishedFileDetail {
    #[serde(default, deserialize_with = "de_opt_u64")]
    publishedfileid: Option<u64>,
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

#[derive(Debug, Clone, Deserialize)]
struct CollectionDetail {
    #[serde(default)]
    result: Option<i32>,
    #[serde(default)]
    children: Vec<CollectionChild>,
}

#[derive(Debug, Clone, Deserialize)]
struct CollectionChild {
    #[serde(default, deserialize_with = "de_opt_u64")]
    publishedfileid: Option<u64>,
    /// 0 = item, 2 = nested collection.
    #[serde(default, deserialize_with = "de_opt_u64")]
    filetype: Option<u64>,
}

/// Split pasted text into tokens. Whitespace, newlines, commas, and semicolons separate links.
pub fn split_input_tokens(raw: &str) -> Vec<&str> {
    raw.split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|token| !token.is_empty())
        .collect()
}

/// Parse one or more links or item IDs from pasted text. Duplicate IDs are removed.
pub fn parse_input_list(raw: &str) -> Result<Vec<ParsedInput>, LookupError> {
    let tokens = split_input_tokens(raw);
    if tokens.is_empty() {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            "Paste a Steam Workshop link or item ID.",
        ));
    }
    if tokens.len() > MAX_INPUTS {
        return Err(LookupError::new(
            LookupErrorKind::InvalidInput,
            format!(
                "Too many links at once ({}). Paste up to {MAX_INPUTS} links in one download.",
                tokens.len()
            ),
        ));
    }
    let multiple = tokens.len() > 1;
    let mut seen = HashSet::new();
    let mut inputs = Vec::new();
    for token in tokens {
        let parsed = parse_input(token).map_err(|err| {
            if multiple && err.kind == LookupErrorKind::InvalidInput {
                LookupError {
                    kind: err.kind,
                    message: format!(
                        "“{}” is not a Workshop link or item ID.",
                        shorten_token(token)
                    ),
                    hint: Some(
                        "Put one item or collection link, or one numeric item ID, on each line."
                            .into(),
                    ),
                    detail: err.detail,
                }
            } else {
                err
            }
        })?;
        if seen.insert(parsed.item_id) {
            inputs.push(parsed);
        }
    }
    Ok(inputs)
}

fn shorten_token(token: &str) -> String {
    let mut chars = token.chars();
    let head: String = chars.by_ref().take(36).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn steam_network_error(err: reqwest::Error) -> LookupError {
    LookupError::new(
        LookupErrorKind::Network,
        "Could not reach Steam. Check your internet connection and try again.",
    )
    .with_detail(err.to_string())
}

fn unexpected_reply(err: impl std::fmt::Display) -> LookupError {
    LookupError::new(
        LookupErrorKind::Network,
        "Steam sent an unexpected reply. Try again in a moment.",
    )
    .with_detail(err.to_string())
}

fn steam_http_error(status: reqwest::StatusCode) -> LookupError {
    LookupError::new(
        LookupErrorKind::Network,
        format!(
            "Steam returned an error (HTTP {}). Try again in a moment.",
            status.as_u16()
        ),
    )
}

fn parse_collection_children(text: &str) -> Result<Option<Vec<CollectionChild>>, serde_json::Error> {
    let parsed: CollectionResponse = serde_json::from_str(text)?;
    Ok(parsed
        .response
        .collectiondetails
        .into_iter()
        .next()
        .and_then(|detail| (detail.result == Some(1)).then_some(detail.children)))
}

/// Fetch the children of a collection. `None` means the ID is not a collection.
fn fetch_collection_children(
    client: &reqwest::blocking::Client,
    collection_id: u64,
) -> Result<Option<Vec<CollectionChild>>, LookupError> {
    let body = format!("collectioncount=1&publishedfileids[0]={collection_id}");
    let response = client
        .post(COLLECTION_URL)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(body)
        .send()
        .map_err(steam_network_error)?;
    if !response.status().is_success() {
        return Err(steam_http_error(response.status()));
    }
    let text = response.text().map_err(unexpected_reply)?;
    parse_collection_children(&text).map_err(unexpected_reply)
}

fn parse_items_details(text: &str) -> Result<Vec<PublishedFileDetail>, serde_json::Error> {
    let parsed: DetailsResponse = serde_json::from_str(text)?;
    Ok(parsed.response.publishedfiledetails)
}

/// Fetch details for several items, in requests of up to `DETAILS_BATCH` IDs.
fn fetch_items_details(
    client: &reqwest::blocking::Client,
    ids: &[u64],
) -> Result<Vec<PublishedFileDetail>, LookupError> {
    let mut all = Vec::new();
    for chunk in ids.chunks(DETAILS_BATCH) {
        let mut body = format!("itemcount={}", chunk.len());
        for (i, id) in chunk.iter().enumerate() {
            body.push_str(&format!("&publishedfileids[{i}]={id}"));
        }
        let response = client
            .post(DETAILS_URL)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .send()
            .map_err(steam_network_error)?;
        if !response.status().is_success() {
            return Err(steam_http_error(response.status()));
        }
        let text = response.text().map_err(unexpected_reply)?;
        all.extend(parse_items_details(&text).map_err(unexpected_reply)?);
    }
    Ok(all)
}

/// Turn one Steam details record into a usable item. `None` if the item is hidden, banned,
/// removed, or not a Workshop item for a Steam game.
fn item_from_detail(detail: &PublishedFileDetail) -> Option<WorkshopItem> {
    if detail.result != Some(1) || detail.banned.unwrap_or(0) != 0 {
        return None;
    }
    let id = detail.publishedfileid.filter(|id| *id != 0)?;
    let app_id = detail
        .consumer_app_id
        .filter(|id| *id != 0)
        .or_else(|| detail.creator_app_id.filter(|id| *id != 0))?;
    let raw_title = detail.title.clone().unwrap_or_default();
    Some(WorkshopItem {
        id,
        app_id,
        title: display_title(&raw_title, id),
        file_size: detail.file_size.filter(|size| *size > 0),
        updated_at: detail.time_updated.filter(|time| *time > 0),
    })
}

fn collection_title(client: &reqwest::blocking::Client, collection_id: u64) -> String {
    if let Ok(details) = fetch_items_details(client, &[collection_id]) {
        if let Some(detail) = details
            .iter()
            .find(|detail| detail.publishedfileid == Some(collection_id) && detail.result == Some(1))
        {
            let raw = detail.title.clone().unwrap_or_default();
            let title = display_title(&raw, collection_id);
            if !title.trim().is_empty() && title != format!("Workshop item {collection_id}") {
                return title;
            }
        }
    }
    format!("Workshop collection {collection_id}")
}

/// Add the item IDs of a collection to `out`, in order, and follow nested collections.
/// A nested collection that is too deep or that cannot be read is not a downloadable item:
/// it is left out and counted as skipped instead.
fn expand_collection_ids(
    children: &[CollectionChild],
    depth: usize,
    fetch: &mut dyn FnMut(u64) -> Result<Option<Vec<CollectionChild>>, LookupError>,
    out: &mut Vec<u64>,
    skipped: &mut usize,
) -> Result<(), LookupError> {
    for child in children {
        let Some(id) = child.publishedfileid.filter(|id| *id != 0) else {
            continue;
        };
        if child.filetype == Some(2) {
            let nested = if depth < MAX_COLLECTION_DEPTH {
                fetch(id)?
            } else {
                None
            };
            match nested {
                Some(nested) => expand_collection_ids(&nested, depth + 1, fetch, out, skipped)?,
                None => *skipped += 1,
            }
            continue;
        }
        out.push(id);
    }
    Ok(())
}

/// Resolve pasted text (item links, item IDs, collection links, or a mix) into the items to
/// download. Collections are expanded, nested collections are followed, and duplicates are
/// dropped. Items inside a collection that cannot be downloaded are skipped; a link to one item
/// that cannot be downloaded gives an error.
pub fn resolve_inputs(
    client: &reqwest::blocking::Client,
    raw: &str,
) -> Result<ResolvedPlan, LookupError> {
    let inputs = parse_input_list(raw)?;
    let mut plan = ResolvedPlan {
        items: Vec::new(),
        collections: Vec::new(),
        skipped: 0,
    };
    let mut seen: HashSet<u64> = HashSet::new();
    let mut seen_collections: HashSet<u64> = HashSet::new();
    for parsed in inputs {
        if let Some(children) = fetch_collection_children(client, parsed.item_id)? {
            if !seen_collections.insert(parsed.item_id) {
                continue;
            }
            let title = collection_title(client, parsed.item_id);
            let mut child_ids = Vec::new();
            let mut fetch = |id| fetch_collection_children(client, id);
            expand_collection_ids(&children, 0, &mut fetch, &mut child_ids, &mut plan.skipped)?;
            // Drop IDs that are already in the plan, and duplicates inside this collection.
            let mut queued: HashSet<u64> = HashSet::new();
            let fresh: Vec<u64> = child_ids
                .into_iter()
                .filter(|id| !seen.contains(id) && queued.insert(*id))
                .collect();
            let mut added = 0usize;
            for chunk in fresh.chunks(DETAILS_BATCH) {
                let details = fetch_items_details(client, chunk)?;
                let mut by_id: HashMap<u64, &PublishedFileDetail> = HashMap::new();
                for detail in &details {
                    if let Some(id) = detail.publishedfileid {
                        by_id.insert(id, detail);
                    }
                }
                for id in chunk {
                    let Some(item) = by_id.get(id).and_then(|detail| item_from_detail(detail))
                    else {
                        // Hidden, banned, or removed. It is not marked as seen, so a direct
                        // link to it still gives its own error.
                        plan.skipped += 1;
                        continue;
                    };
                    if plan.items.len() >= MAX_PLAN_ITEMS {
                        plan.skipped += 1;
                        continue;
                    }
                    seen.insert(*id);
                    plan.items.push(item);
                    added += 1;
                }
            }
            plan.collections.push(CollectionInfo {
                id: parsed.item_id,
                title,
                item_count: added,
            });
        } else {
            if seen.contains(&parsed.item_id) {
                continue;
            }
            // The collection check above already said this ID is not a collection.
            let item = lookup_item_details(client, parsed.item_id)?;
            if plan.items.len() >= MAX_PLAN_ITEMS {
                plan.skipped += 1;
                continue;
            }
            seen.insert(parsed.item_id);
            plan.items.push(item);
        }
    }
    if plan.items.is_empty() {
        let message = match plan.collections.first() {
            Some(collection) => format!(
                "The collection “{}” has no items that can be downloaded.",
                collection.title
            ),
            None => "No Workshop items were found in the input.".to_string(),
        };
        return Err(LookupError::new(LookupErrorKind::NotFound, message).with_hint(
            "Collections must be public and hold at least one item that is not hidden or removed.",
        ));
    }
    Ok(plan)
}

/// Parse the reply of the Steam store's app details call for an app name.
pub fn parse_game_name(json: &str, app_id: u32) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let entry = value.get(app_id.to_string())?;
    if entry.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }
    let name = entry.get("data")?.get("name")?.as_str()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Look up a game's display name from the Steam store. `None` if Steam has no name for it.
pub fn fetch_game_name(client: &reqwest::blocking::Client, app_id: u32) -> Option<String> {
    let url = format!(
        "https://store.steampowered.com/api/appdetails?appids={app_id}&filters=basic&l=en"
    );
    let response = client.get(&url).send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    parse_game_name(&response.text().ok()?, app_id)
}

/// Format a Unix time as a short date in UTC, such as `3 Feb 2025`.
pub fn format_date(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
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

    #[test]
    fn parses_lists_of_links_and_ids() {
        let list = parse_input_list(
            "454118349, https://steamcommunity.com/sharedfiles/filedetails/?id=1753134636\n454118349; 123\n",
        )
        .unwrap();
        let ids: Vec<u64> = list.iter().map(|p| p.item_id).collect();
        assert_eq!(ids, vec![454118349, 1753134636, 123]);
    }

    #[test]
    fn rejects_bad_tokens_in_a_list() {
        let err = parse_input_list("454118349\nnot-a-link").unwrap_err();
        assert_eq!(err.kind, LookupErrorKind::InvalidInput);
        assert!(err.message.contains("not-a-link"), "{}", err.message);
        assert!(err.hint.is_some());
    }

    #[test]
    fn limits_input_count() {
        let many: Vec<String> = (1..=(MAX_INPUTS as u64 + 1)).map(|n| n.to_string()).collect();
        let err = parse_input_list(&many.join("\n")).unwrap_err();
        assert!(err.message.contains("Too many links"), "{}", err.message);
    }

    #[test]
    fn separates_collection_children_from_other_ids() {
        let collection = r#"{"response":{"result":1,"resultcount":1,"collectiondetails":[{"publishedfileid":"128428201","result":1,"children":[{"publishedfileid":"128424524","sortorder":1,"filetype":0},{"publishedfileid":"128425775","sortorder":2,"filetype":2}]}]}}"#;
        let children = parse_collection_children(collection).unwrap().unwrap();
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].publishedfileid, Some(128424524));
        assert_eq!(children[0].filetype, Some(0));
        assert_eq!(children[1].filetype, Some(2));

        let not_collection = r#"{"response":{"result":1,"resultcount":0,"collectiondetails":[{"publishedfileid":"3268865488","result":9}]}}"#;
        assert!(parse_collection_children(not_collection).unwrap().is_none());
    }

    #[test]
    fn collection_ids_never_enter_the_item_list() {
        let child = |id: u64, filetype: u32| -> CollectionChild {
            serde_json::from_str(&format!(
                r#"{{"publishedfileid":"{id}","sortorder":1,"filetype":{filetype}}}"#
            ))
            .unwrap()
        };
        let root = vec![child(1, 0), child(10, 2)];
        let mut fetched = Vec::new();
        let mut fetch = |id: u64| -> Result<Option<Vec<CollectionChild>>, LookupError> {
            fetched.push(id);
            if (10..=40).contains(&id) {
                Ok(Some(vec![child(1 + id / 10, 0), child(id + 10, 2)]))
            } else {
                Ok(None)
            }
        };
        let mut out = Vec::new();
        let mut skipped = 0;
        expand_collection_ids(&root, 0, &mut fetch, &mut out, &mut skipped).unwrap();
        assert_eq!(out, vec![1, 2, 3, 4, 5], "only real items are added");
        assert_eq!(skipped, 1, "the collection below the depth limit is skipped");
        assert_eq!(fetched, vec![10, 20, 30, 40], "collection 50 is too deep to read");

        // A nested collection that Steam does not return is skipped, not queued as an item.
        let broken = vec![child(77, 2)];
        let mut fetch = |_id: u64| -> Result<Option<Vec<CollectionChild>>, LookupError> { Ok(None) };
        let mut out = Vec::new();
        let mut skipped = 0;
        expand_collection_ids(&broken, 0, &mut fetch, &mut out, &mut skipped).unwrap();
        assert!(out.is_empty());
        assert_eq!(skipped, 1);
    }

    #[test]
    fn builds_items_from_batch_details() {
        let text = r#"{"response":{"result":1,"resultcount":3,"publishedfiledetails":[
            {"publishedfileid":"11","result":1,"creator_app_id":550,"consumer_app_id":550,"title":"Alpha  Map","file_size":"1234","banned":0,"time_updated":"1706918400"},
            {"publishedfileid":"12","result":9},
            {"publishedfileid":"13","result":1,"consumer_app_id":440,"title":"Hidden","banned":1}
        ]}}"#;
        let details = parse_items_details(text).unwrap();
        assert_eq!(details.len(), 3);
        let first = item_from_detail(&details[0]).unwrap();
        assert_eq!(first.id, 11);
        assert_eq!(first.app_id, 550);
        assert_eq!(first.title, "Alpha Map");
        assert_eq!(first.file_size, Some(1234));
        assert_eq!(first.updated_at, Some(1_706_918_400));
        assert!(item_from_detail(&details[1]).is_none(), "removed items are skipped");
        assert!(item_from_detail(&details[2]).is_none(), "banned items are skipped");
    }

    #[test]
    fn reads_game_name_from_store_reply() {
        let json = r#"{"255710":{"success":true,"data":{"type":"game","name":"Cities: Skylines","steam_appid":255710}}}"#;
        assert_eq!(parse_game_name(json, 255710).as_deref(), Some("Cities: Skylines"));
        assert_eq!(parse_game_name(json, 440), None);
        assert_eq!(
            parse_game_name(r#"{"999":{"success":false}}"#, 999),
            None
        );
        assert_eq!(parse_game_name("not json", 1), None);
    }

    #[test]
    fn formats_dates() {
        assert_eq!(format_date(0), "1 Jan 1970");
        assert_eq!(format_date(1_706_918_400), "3 Feb 2024");
        assert_eq!(format_date(1_735_689_600), "1 Jan 2025");
        assert_eq!(format_date(1_563_683_966), "21 Jul 2019");
    }
}
