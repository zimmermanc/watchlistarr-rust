use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use reqwest::header::{ETAG, LAST_MODIFIED};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

const MAX_TITLE_LEN: usize = 180;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedCollectionItem {
    pub source: String,
    pub collection_name: Option<String>,
    pub title: String,
    pub url: Option<String>,
    pub raw_path: String,
    pub raw_fields: BTreeMap<String, String>,
    pub discovered_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SentinelHit {
    pub title: Option<String>,
    pub url: Option<String>,
    pub context: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedInspectReport {
    pub source: String,
    pub requested_url: String,
    pub http_status: u16,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub html_bytes: usize,
    pub extracted_string_count: usize,
    pub candidate_items: Vec<SharedCollectionItem>,
    pub sentinel: Option<String>,
    pub sentinel_hits: Vec<SentinelHit>,
    pub warnings: Vec<String>,
    pub inspected_at: DateTime<Utc>,
}

pub async fn inspect_shared_url(url: &str, sentinel: Option<&str>) -> Result<SharedInspectReport> {
    validate_shared_url(url)?;

    let client = reqwest::Client::builder()
        .user_agent("watchlistarr-rust/google-watchlist-shared-spike")
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()?;

    let response = client
        .get(url)
        .send()
        .await
        .context("fetch shared collection URL")?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response
        .text()
        .await
        .context("read shared collection response")?;

    if !status.is_success() {
        return Err(anyhow!(
            "shared collection request failed with status {}",
            status
        ));
    }

    Ok(inspect_shared_html(
        url,
        status.as_u16(),
        headers
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(redact_sensitive),
        headers
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string()),
        &body,
        sentinel,
    ))
}

pub fn inspect_shared_html(
    requested_url: &str,
    http_status: u16,
    etag: Option<String>,
    last_modified: Option<String>,
    html: &str,
    sentinel: Option<&str>,
) -> SharedInspectReport {
    let inspected_at = Utc::now();
    let mut warnings = vec![
        "Shared collection URLs may expose the collection to anyone with the link; treat the URL like a secret.".to_string(),
        "This parser is a spike: Google page structure may change without notice.".to_string(),
    ];

    let decoded_html = decode_html_entities(html);
    let mut strings = extract_jsonish_strings(html);
    strings.extend(extract_visible_text_chunks(&decoded_html));
    strings.sort();
    strings.dedup();

    let json_items = extract_json_ld_items(html, inspected_at);
    let heuristic_items = extract_heuristic_items(&strings, inspected_at);
    let mut candidate_items = json_items;
    candidate_items.extend(heuristic_items);
    candidate_items = dedupe_items(candidate_items);

    if candidate_items.is_empty() {
        warnings.push("No candidate media items were extracted; try confirming the link is public/view-only and includes visible collection items.".to_string());
    }

    let sentinel_hits = sentinel
        .filter(|s| !s.trim().is_empty())
        .map(|s| find_sentinel_hits(s, &strings, &candidate_items, html))
        .unwrap_or_default();

    SharedInspectReport {
        source: "google-shared-collection".to_string(),
        requested_url: redact_sensitive(requested_url),
        http_status,
        etag,
        last_modified,
        html_bytes: html.len(),
        extracted_string_count: strings.len(),
        candidate_items,
        sentinel: sentinel.map(|s| s.to_string()),
        sentinel_hits,
        warnings,
        inspected_at,
    }
}

pub fn render_shared_report(report: &SharedInspectReport) -> String {
    let mut out = String::new();
    out.push_str("Google shared collection inspection\n");
    out.push_str(&format!("  URL: {}\n", report.requested_url));
    out.push_str(&format!("  HTTP status: {}\n", report.http_status));
    out.push_str(&format!("  HTML bytes: {}\n", report.html_bytes));
    out.push_str(&format!(
        "  Extracted strings: {}\n",
        report.extracted_string_count
    ));
    out.push_str(&format!(
        "  Candidate items: {}\n",
        report.candidate_items.len()
    ));
    if let Some(etag) = &report.etag {
        out.push_str(&format!("  ETag: {}\n", etag));
    }
    if let Some(last_modified) = &report.last_modified {
        out.push_str(&format!("  Last-Modified: {}\n", last_modified));
    }

    if let Some(sentinel) = &report.sentinel {
        out.push_str(&format!("  Sentinel: {}\n", sentinel));
        out.push_str(&format!(
            "  Sentinel hits: {}\n",
            report.sentinel_hits.len()
        ));
    }

    if !report.warnings.is_empty() {
        out.push_str("\nWarnings:\n");
        for warning in &report.warnings {
            out.push_str(&format!("  - {}\n", warning));
        }
    }

    if !report.sentinel_hits.is_empty() {
        out.push_str("\nSentinel hits:\n");
        for hit in &report.sentinel_hits {
            out.push_str(&format!(
                "  - title={} url={} context={}\n",
                hit.title.as_deref().unwrap_or("<unknown>"),
                hit.url.as_deref().unwrap_or("<none>"),
                hit.context
            ));
        }
    }

    if !report.candidate_items.is_empty() {
        out.push_str("\nCandidate items:\n");
        for item in report.candidate_items.iter().take(50) {
            out.push_str(&format!(
                "  - {}{}\n",
                item.title,
                item.url
                    .as_ref()
                    .map(|url| format!(" ({})", url))
                    .unwrap_or_default()
            ));
        }
        if report.candidate_items.len() > 50 {
            out.push_str(&format!(
                "  ... {} more\n",
                report.candidate_items.len() - 50
            ));
        }
    }

    out
}

fn validate_shared_url(url: &str) -> Result<()> {
    let parsed = Url::parse(url).context("shared collection URL must be absolute")?;
    match parsed.scheme() {
        "https" => {}
        "http" => {
            if parsed.host_str() != Some("localhost") && parsed.host_str() != Some("127.0.0.1") {
                return Err(anyhow!("shared collection URL must use https"));
            }
        }
        _ => return Err(anyhow!("shared collection URL must use http(s)")),
    }

    let host = parsed.host_str().unwrap_or_default();
    let allowed = host == "google.com"
        || host.ends_with(".google.com")
        || host == "localhost"
        || host == "127.0.0.1";
    if !allowed {
        return Err(anyhow!("expected a google.com shared collection URL"));
    }

    Ok(())
}

fn extract_json_ld_items(html: &str, discovered_at: DateTime<Utc>) -> Vec<SharedCollectionItem> {
    let mut items = Vec::new();
    let lower = html.to_lowercase();
    let mut cursor = 0;

    while let Some(script_pos) = lower[cursor..].find("<script") {
        let start = cursor + script_pos;
        let Some(open_end_rel) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + open_end_rel + 1;
        let tag = &lower[start..open_end];
        let Some(close_rel) = lower[open_end..].find("</script>") else {
            break;
        };
        let close = open_end + close_rel;

        if tag.contains("application/ld+json") {
            let script = html[open_end..close].trim();
            if let Ok(value) = serde_json::from_str::<Value>(script) {
                collect_json_value_items(&value, "$", &mut items, discovered_at);
            }
        }
        cursor = close + "</script>".len();
    }

    items
}

fn collect_json_value_items(
    value: &Value,
    path: &str,
    items: &mut Vec<SharedCollectionItem>,
    discovered_at: DateTime<Utc>,
) {
    match value {
        Value::Object(map) => {
            let title = map
                .get("name")
                .or_else(|| map.get("title"))
                .and_then(Value::as_str)
                .filter(|s| looks_like_title(s));
            if let Some(title) = title {
                let url = map
                    .get("url")
                    .or_else(|| map.get("sameAs"))
                    .and_then(Value::as_str)
                    .filter(|s| looks_like_url(s))
                    .map(redact_sensitive);
                let mut raw_fields = BTreeMap::new();
                raw_fields.insert("extractor".to_string(), "json-ld".to_string());
                items.push(SharedCollectionItem {
                    source: "google-shared-collection".to_string(),
                    collection_name: None,
                    title: title.to_string(),
                    url,
                    raw_path: path.to_string(),
                    raw_fields,
                    discovered_at,
                });
            }

            for (key, child) in map {
                collect_json_value_items(child, &format!("{}.{}", path, key), items, discovered_at);
            }
        }
        Value::Array(values) => {
            for (index, child) in values.iter().enumerate() {
                collect_json_value_items(
                    child,
                    &format!("{}[{}]", path, index),
                    items,
                    discovered_at,
                );
            }
        }
        _ => {}
    }
}

fn extract_heuristic_items(
    strings: &[String],
    discovered_at: DateTime<Utc>,
) -> Vec<SharedCollectionItem> {
    let mut items = Vec::new();

    for (index, title) in strings.iter().enumerate() {
        if !looks_like_title(title) {
            continue;
        }

        let nearby_url = nearby_url(strings, index);
        let mut raw_fields = BTreeMap::new();
        raw_fields.insert("extractor".to_string(), "jsonish-string-window".to_string());
        raw_fields.insert("string_index".to_string(), index.to_string());

        items.push(SharedCollectionItem {
            source: "google-shared-collection".to_string(),
            collection_name: None,
            title: title.clone(),
            url: nearby_url.map(|s| redact_sensitive(&s)),
            raw_path: format!("strings[{}]", index),
            raw_fields,
            discovered_at,
        });
    }

    items
}

fn nearby_url(strings: &[String], index: usize) -> Option<String> {
    let start = index.saturating_sub(6);
    let end = usize::min(strings.len(), index + 7);
    strings[start..end]
        .iter()
        .find(|s| looks_like_url(s))
        .cloned()
}

fn find_sentinel_hits(
    sentinel: &str,
    strings: &[String],
    candidate_items: &[SharedCollectionItem],
    html: &str,
) -> Vec<SentinelHit> {
    let needle = sentinel.to_lowercase();
    let mut hits = Vec::new();

    for item in candidate_items {
        if item.title.to_lowercase().contains(&needle)
            || item
                .url
                .as_deref()
                .unwrap_or_default()
                .to_lowercase()
                .contains(&needle)
        {
            hits.push(SentinelHit {
                title: Some(item.title.clone()),
                url: item.url.clone(),
                context: "candidate-item".to_string(),
            });
        }
    }

    for text in strings {
        if text.to_lowercase().contains(&needle) {
            hits.push(SentinelHit {
                title: None,
                url: None,
                context: truncate(&redact_sensitive(text), 220),
            });
        }
    }

    if hits.is_empty() {
        let lower_html = html.to_lowercase();
        if let Some(pos) = lower_html.find(&needle) {
            let start = pos.saturating_sub(80);
            let end = usize::min(html.len(), pos + sentinel.len() + 80);
            hits.push(SentinelHit {
                title: None,
                url: None,
                context: truncate(&redact_sensitive(&html[start..end]), 220),
            });
        }
    }

    hits.sort_by(|a, b| a.context.cmp(&b.context).then(a.title.cmp(&b.title)));
    hits.dedup_by(|a, b| a.title == b.title && a.url == b.url && a.context == b.context);
    hits
}

fn extract_jsonish_strings(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }

        let start = i;
        i += 1;
        let mut escaped = false;
        while i < bytes.len() {
            let b = bytes[i];
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                let raw = &input[start..=i];
                if let Ok(decoded) = serde_json::from_str::<String>(raw) {
                    let decoded = decode_html_entities(&decoded).trim().to_string();
                    if decoded.len() >= 2 {
                        out.push(decoded);
                    }
                }
                break;
            }
            i += 1;
        }
        i += 1;
    }

    out
}

fn extract_visible_text_chunks(html: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut in_tag = false;
    let mut current = String::new();

    for ch in html.chars() {
        match ch {
            '<' => {
                push_text_chunk(&mut chunks, &mut current);
                in_tag = true;
            }
            '>' => in_tag = false,
            _ if !in_tag => current.push(ch),
            _ => {}
        }
    }
    push_text_chunk(&mut chunks, &mut current);
    chunks
}

fn push_text_chunk(chunks: &mut Vec<String>, current: &mut String) {
    let normalized = current.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.len() >= 2 {
        chunks.push(normalized);
    }
    current.clear();
}

fn looks_like_title(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 2 || trimmed.len() > MAX_TITLE_LEN {
        return false;
    }
    if looks_like_url(trimmed) || trimmed.contains('{') || trimmed.contains('}') {
        return false;
    }
    let lower = trimmed.to_lowercase();
    let noise_prefixes = [
        "http", "//", "www.", "aria-", "data-", "var ", "function", "google", "youtube",
    ];
    if noise_prefixes
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return false;
    }
    if lower.contains("google") && lower.contains("privacy") {
        return false;
    }
    trimmed.chars().any(|ch| ch.is_alphabetic())
}

fn looks_like_url(value: &str) -> bool {
    value.starts_with("https://") || value.starts_with("http://")
}

fn dedupe_items(items: Vec<SharedCollectionItem>) -> Vec<SharedCollectionItem> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let key = (
            item.title.to_lowercase(),
            item.url.clone().unwrap_or_default(),
        );
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

pub fn redact_sensitive(input: &str) -> String {
    let mut output = input.to_string();

    for marker in [
        "access_token=",
        "refresh_token=",
        "token=",
        "key=",
        "X-Goog-Signature=",
        "X-Goog-Credential=",
        "X-Goog-Algorithm=",
    ] {
        output = redact_query_value(&output, marker);
    }

    if output.len() > 220 && looks_like_url(&output) {
        output.truncate(180);
        output.push_str("…[redacted-long-url]");
    }

    output
}

fn redact_query_value(input: &str, marker: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(pos) = rest.find(marker) {
        output.push_str(&rest[..pos + marker.len()]);
        output.push_str("[redacted]");
        let after = &rest[pos + marker.len()..];
        let next_sep = after
            .find(['&', '#', ' ', '\'', '"'])
            .unwrap_or(after.len());
        output.push_str(&after[next_sep..]);
        rest = "";
    }
    output.push_str(rest);
    output
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&amp;", "&")
        .replace("&#38;", "&")
        .replace("&lt;", "<")
        .replace("&#60;", "<")
        .replace("&gt;", ">")
        .replace("&#62;", ">")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn truncate(value: &str, max_len: usize) -> String {
    if value.len() <= max_len {
        return value.to_string();
    }
    let mut output = value.to_string();
    output.truncate(max_len);
    output.push('…');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_ld_item_and_sentinel() {
        let html = r#"
          <html><head>
          <script type="application/ld+json">
          {"@context":"https://schema.org","@type":"ItemList","itemListElement":[{"@type":"Movie","name":"A Very Unique Sentinel Movie","url":"https://www.google.com/search?kgmid=/m/abc&token=secret"}]}
          </script>
          </head><body>Watchlist</body></html>
        "#;

        let report = inspect_shared_html(
            "https://www.google.com/interests/saved/list/example",
            200,
            None,
            None,
            html,
            Some("Unique Sentinel"),
        );

        let item = report
            .candidate_items
            .iter()
            .find(|item| item.title == "A Very Unique Sentinel Movie")
            .expect("expected JSON-LD sentinel movie item");
        assert!(item.url.as_deref().unwrap().contains("token=[redacted]"));
        assert!(!report.sentinel_hits.is_empty());
    }

    #[test]
    fn extracts_jsonish_string_window_item() {
        let html = r#"
          <script nonce="abc">AF_initDataCallback({data:["https://www.google.com/search?q=Movie", "String Window Sentinel Show", "thumbnail"]});</script>
        "#;

        let report = inspect_shared_html(
            "https://www.google.com/saved/example",
            200,
            None,
            None,
            html,
            Some("Sentinel Show"),
        );

        assert!(report
            .candidate_items
            .iter()
            .any(|item| item.title == "String Window Sentinel Show"));
        assert!(!report.sentinel_hits.is_empty());
    }

    #[test]
    fn redacts_signed_and_long_urls() {
        let signed = "https://storage.googleapis.com/archive?X-Goog-Signature=abcdef&X-Goog-Credential=me&access_token=tok";
        let redacted = redact_sensitive(signed);
        assert!(!redacted.contains("abcdef"));
        assert!(!redacted.contains("=tok"));
        assert!(redacted.contains("X-Goog-Signature=[redacted]"));
        assert!(redacted.contains("access_token=[redacted]"));
    }

    #[test]
    fn rejects_non_google_urls() {
        assert!(validate_shared_url("https://example.com/foo").is_err());
        assert!(validate_shared_url("https://www.google.com/saved/foo").is_ok());
    }
}
