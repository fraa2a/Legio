use serde::{Deserialize, Deserializer, Serialize, de::IgnoredAny};
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::HashSet};

pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportDiagnostics {
    pub rejected: usize,
    pub unsupported: usize,
    pub unresolved: usize,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HydraDownload {
    pub title: String,
    pub uris: Vec<String>,
    #[serde(default)]
    pub upload_date: Option<String>,
    #[serde(default)]
    pub file_size: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct HydraSource {
    pub name: String,
    pub downloads: Vec<HydraDownload>,
    #[serde(default)]
    pub diagnostics: ImportDiagnostics,
}

pub(crate) fn valid_uri(uri: &str) -> bool {
    if uri.len() > 8192 || uri.chars().any(char::is_control) {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(uri) else {
        return false;
    };
    match url.scheme() {
        "http" | "https" => {
            crate::public_address::is_public_host(&url)
                && url.username().is_empty()
                && url.password().is_none()
        }
        "magnet" => url.query_pairs().any(|(key, value)| {
            key == "xt" && (value.starts_with("urn:btih:") || value.starts_with("urn:btmh:"))
        }),
        _ => false,
    }
}

pub(crate) fn paid_or_backend_only(uri: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(uri) else {
        return false;
    };
    url.host_str().is_some_and(|host| {
        [
            "real-debrid.com",
            "alldebrid.com",
            "premiumize.me",
            "torbox.app",
            "vikingfile.com",
            "datanodes.to",
        ]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
    })
}

pub(crate) fn parse(bytes: &[u8]) -> Result<HydraSource, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Document<'a> {
        #[serde(borrow, default)]
        name: Cow<'a, str>,
        #[serde(borrow)]
        downloads: Option<Vec<&'a RawValue>>,
        #[serde(default, deserialize_with = "schema_version_present")]
        schema_version: bool,
    }

    fn schema_version_present<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<bool, D::Error> {
        IgnoredAny::deserialize(deserializer).map(|_| true)
    }

    if bytes.len() > MAX_BYTES {
        return Err("Hydra source exceeds the 32 MiB limit".into());
    }
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err("Invalid source JSON".into());
    }
    let document: Document<'_> =
        serde_json::from_slice(bytes).map_err(|_| "Invalid Hydra source JSON or field types")?;
    if document.schema_version {
        return Err("Native manifests must use the Legio parser".into());
    }
    let name = document.name.trim();
    if name.is_empty() || document.name.len() > 128 || document.name.chars().any(char::is_control) {
        return Err("Hydra source requires a nonempty name of at most 128 bytes".into());
    }
    let records = document
        .downloads
        .ok_or("Hydra source requires a downloads array")?;
    if records.len() > 100_000 {
        return Err("Hydra source exceeds 100000 records".into());
    }
    let mut source = HydraSource {
        name: name.to_owned(),
        downloads: Vec::new(),
        diagnostics: ImportDiagnostics::default(),
    };
    let mut seen = HashSet::new();
    for (index, record) in records.into_iter().enumerate() {
        let Ok(mut entry) = serde_json::from_str::<HydraDownload>(record.get()) else {
            source.diagnostics.rejected += 1;
            if source.diagnostics.reasons.len() < 200 {
                source
                    .diagnostics
                    .reasons
                    .push(format!("Record {index}: invalid title or URI list"));
            }
            continue;
        };
        entry.title = entry.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let valid = !entry.title.trim().is_empty()
            && entry.title.len() <= 512
            && !entry.title.chars().any(char::is_control)
            && !entry.uris.is_empty()
            && entry.uris.len() <= 256;
        if !valid {
            source.diagnostics.rejected += 1;
            if source.diagnostics.reasons.len() < 200 {
                source.diagnostics.reasons.push(format!(
                    "Record {index}: invalid title or unsupported URI scheme"
                ));
            }
            continue;
        }
        if !entry.uris.iter().any(|uri| valid_uri(uri)) {
            source.diagnostics.rejected += 1;
            continue;
        }
        let mut links = HashSet::new();
        let original_count = entry.uris.len();
        entry
            .uris
            .retain(|uri| crate::download_selection::supported(uri) && links.insert(uri.clone()));
        source.diagnostics.unsupported += original_count - entry.uris.len();
        if entry.uris.is_empty() {
            continue;
        }
        let mut stable_uris = entry.uris.clone();
        stable_uris.sort();
        if seen.insert((entry.title.clone(), stable_uris)) {
            source.downloads.push(entry);
        }
    }
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_release_page_whitespace_but_rejects_control_characters() {
        let source = parse(br#"{"name":"SteamGG","downloads":[{"title":"Scritchy Scratchy Free Download (Build\t22395563)","uris":["https://example.test/game.zip"]},{"title":"Bad\u0007Title","uris":["https://example.test/game.zip"]}]}"#).unwrap();
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(
            source.downloads[0].title,
            "Scritchy Scratchy Free Download (Build 22395563)"
        );
        assert_eq!(source.diagnostics.rejected, 1);
    }

    #[test]
    fn parses_source_name_mirrors_and_optional_metadata() {
        let source = parse(br#"{"name":"SteamGG","downloads":[{"title":"Portal v1.0 [SteamGG]","uris":["https://gofile.io/d/example","https://pixeldrain.com/u/example"],"uploadDate":"2026-10-17T00:00:00Z","fileSize":"1.2 GB","verified":true}]}"#).unwrap();
        assert_eq!(source.name, "SteamGG");
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(source.downloads[0].uris.len(), 2);
        assert_eq!(source.downloads[0].file_size.as_deref(), Some("1.2 GB"));
    }

    #[test]
    fn partial_import_reports_invalid_records_without_discarding_valid_ones() {
        let source = parse(br#"{"name":"Public","downloads":[{"title":"Portal","uris":["https://example.test/file.zip"]},{"title":"Invalid","uris":["file:///etc/passwd"]},{"title":"Paid","uris":["https://real-debrid.com/d/test"]}]}"#).unwrap();
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(source.diagnostics.rejected, 1);
        assert_eq!(source.diagnostics.unsupported, 1);
    }

    #[test]
    fn rejects_links_to_private_hosts() {
        assert!(!valid_uri("http://169.254.169.254/latest/meta-data"));
        assert!(!valid_uri("http://localhost:8080/game.zip"));
        assert!(!valid_uri("https://[fd00::1]/game.zip"));
        assert!(valid_uri("https://example.test/game.zip"));
    }

    #[test]
    fn rejects_invalid_document_shapes() {
        assert!(parse(br#"{"name":"","downloads":[]}"#).is_err());
        assert!(parse(br#"{"schemaVersion":1,"downloads":[]}"#).is_err());
        assert!(parse(br#"{"name":"Public","downloads":[],"schemaVersion":null}"#).is_err());
        assert!(parse(br#"{"name":"Public","downloads":"wrong"}"#).is_err());
        assert!(parse(br#"["Public",[]]"#).is_err());
    }

    #[test]
    fn caps_record_reasons() {
        let bytes = format!(
            r#"{{"name":"Public","downloads":[{}null]}}"#,
            "null,".repeat(200)
        );
        let source = parse(bytes.as_bytes()).unwrap();
        assert!(source.downloads.is_empty());
        assert_eq!(source.diagnostics.rejected, 201);
        assert_eq!(source.diagnostics.reasons.len(), 200);
        assert_eq!(
            source.diagnostics.reasons[199],
            "Record 199: invalid title or URI list"
        );
    }

    #[test]
    fn enforces_source_limits() {
        assert_eq!(
            parse(&vec![b' '; MAX_BYTES + 1]).unwrap_err(),
            "Hydra source exceeds the 32 MiB limit"
        );
        let records = "null,".repeat(100_000);
        let bytes = format!(r#"{{"name":"Public","downloads":[{records}null]}}"#);
        assert_eq!(
            parse(bytes.as_bytes()).unwrap_err(),
            "Hydra source exceeds 100000 records"
        );
    }

    #[test]
    fn deduplicates_links_and_records() {
        let source = parse(br#"{"name":"Public","downloads":[
            {"title":"Portal","uris":["https://example.test/a.zip","https://example.test/b.zip","https://example.test/a.zip"]},
            {"title":"Portal","uris":["https://example.test/b.zip","https://example.test/a.zip"]}
        ]}"#).unwrap();
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(
            source.downloads[0].uris,
            ["https://example.test/a.zip", "https://example.test/b.zip"]
        );
        assert_eq!(source.diagnostics.unsupported, 1);
    }

    #[test]
    fn unsupported_only_entries_are_omitted_and_valid_mirrors_keep_json_order() {
        let source = parse(br#"{"name":"SteamGG","downloads":[{"title":"Hidden","uris":["https://datanodes.to/a","https://vikingfile.com/f/a","https://filekeeper.net/a/game.zip","https://akirabox.com/a/file"]},{"title":"Visible","uris":["magnet:?xt=urn:btih:abc","https://example.test/first.zip","https://gofile.io/d/second","file:///wrong"]}]}"#).unwrap();
        assert_eq!(source.downloads.len(), 1);
        assert_eq!(source.downloads[0].title, "Visible");
        assert_eq!(
            source.downloads[0].uris,
            vec![
                "https://example.test/first.zip",
                "https://gofile.io/d/second"
            ]
        );
    }
}
