use crate::{
    hydra_source::{self, HydraSource, ImportDiagnostics},
    legio_source::{self, Download, Manifest, Release, SourceEntry},
    source_matching::{MatchResult, normalized_title},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{IgnoredAny, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceFormat {
    #[default]
    Legio,
    Hydra,
}

#[derive(Clone)]
pub(crate) struct SourceCatalog {
    pub format: SourceFormat,
    pub name: Option<String>,
    pub manifest: Manifest,
    pub candidates: BTreeMap<String, Vec<String>>,
    pub diagnostics: ImportDiagnostics,
    pub raw_hydra: Option<HydraSource>,
    pub matches: HashMap<String, u32>,
    /// Normalized Hydra titles the title lookup found no game for.
    pub misses: HashSet<String>,
}

impl SourceCatalog {
    pub(crate) fn supports_title(&self, title: &str) -> bool {
        self.raw_hydra.as_ref().is_some_and(|raw| {
            raw.downloads.iter().any(|entry| {
                entry.title == title
                    && entry
                        .uris
                        .iter()
                        .any(|uri| crate::download_selection::supported(uri))
            })
        })
    }

    pub(crate) fn unidentified_titles(
        &self,
        manual_titles: &[String],
        limit: usize,
    ) -> Vec<String> {
        let Some(raw) = &self.raw_hydra else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        raw.downloads
            .iter()
            .filter(|entry| {
                !self.matches.contains_key(&entry.title)
                    && manual_titles.binary_search(&entry.title).is_err()
                    && entry
                        .uris
                        .iter()
                        .any(|uri| crate::download_selection::supported(uri))
                    && seen.insert(entry.title.as_str())
            })
            .take(limit)
            .map(|entry| entry.title.clone())
            .collect()
    }

    pub(crate) fn apply_overrides(mut self, overrides: HashMap<String, u32>) -> Self {
        if let Some(raw) = self.raw_hydra.take() {
            let mut effective = self.matches.clone();
            effective.extend(overrides);
            let mut catalog = from_hydra(raw, &[], effective);
            // Refresh reuses automatic matches. Overrides belong to the separate SQLite table.
            catalog.matches = self.matches;
            catalog.misses = self.misses;
            catalog.diagnostics.reasons = self.diagnostics.reasons;
            catalog
        } else {
            self
        }
    }

    pub(crate) fn link_uris(&self) -> impl Iterator<Item = &str> {
        self.candidates
            .values()
            .flatten()
            .map(String::as_str)
            .chain(
                self.manifest
                    .verified
                    .iter()
                    .chain(&self.manifest.unverified)
                    .map(|entry| entry.download.url.as_str()),
            )
    }

    pub(crate) fn native(mut manifest: Manifest) -> Self {
        let mut candidates = BTreeMap::new();
        for entries in [&mut manifest.verified, &mut manifest.unverified] {
            entries.retain_mut(|entry| {
                let mut urls = vec![entry.download.url.clone()];
                for mirror in &entry.download.mirrors {
                    if !urls.contains(mirror) {
                        urls.push(mirror.clone());
                    }
                }
                urls.retain(|url| crate::download_selection::supported(url));
                let Some(first) = urls.first() else {
                    return false;
                };
                entry.download.url = first.clone();
                entry.download.mirrors = urls.iter().skip(1).cloned().collect();
                if let Some(id) = &entry.id {
                    candidates.insert(id.clone(), urls);
                }
                true
            });
        }
        Self {
            format: SourceFormat::Legio,
            name: manifest.name.clone(),
            manifest,
            candidates,
            diagnostics: ImportDiagnostics::default(),
            raw_hydra: None,
            matches: HashMap::new(),
            misses: HashSet::new(),
        }
    }
}

pub(crate) fn is_native_schema(bytes: &[u8]) -> Result<bool, String> {
    #[derive(Deserialize)]
    #[serde(field_identifier)]
    enum Field {
        #[serde(rename = "schemaVersion")]
        SchemaVersion,
        #[serde(other)]
        Other,
    }

    struct SchemaVisitor;

    impl<'de> Visitor<'de> for SchemaVisitor {
        type Value = bool;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a source object")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
            let mut native = false;
            while let Some(field) = map.next_key::<Field>()? {
                native |= matches!(field, Field::SchemaVersion);
                map.next_value::<IgnoredAny>()?;
            }
            Ok(native)
        }
    }

    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    deserializer
        .deserialize_map(SchemaVisitor)
        .and_then(|native| deserializer.end().map(|()| native))
        .map_err(|_| "Invalid source JSON".into())
}

fn parse_native(bytes: &[u8]) -> Result<SourceCatalog, String> {
    legio_source::parse_manifest(bytes)
        .map(SourceCatalog::native)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) fn parse_source(bytes: &[u8], games: &[(u32, String)]) -> Result<SourceCatalog, String> {
    parse_source_with_games(bytes, || Ok(games))
}

pub(crate) fn parse_source_with_games<G: AsRef<[(u32, String)]>>(
    bytes: &[u8],
    load_games: impl FnOnce() -> Result<G, String>,
) -> Result<SourceCatalog, String> {
    if bytes.len() > hydra_source::MAX_BYTES {
        return Err("Source exceeds the size limit".into());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'<') {
        return Err(
            "The source returned a web page. Use a direct JSON URL or import a local JSON file."
                .into(),
        );
    }
    if is_native_schema(bytes)? {
        return parse_native(bytes);
    }
    let raw = hydra_source::parse(bytes)?;
    let games = load_games()?;
    Ok(from_hydra(raw, games.as_ref(), HashMap::new()))
}

pub(crate) fn from_hydra(
    raw: HydraSource,
    games: &[(u32, String)],
    matches: HashMap<String, u32>,
) -> SourceCatalog {
    from_hydra_with_search(raw, games, matches, crate::source_search::find_matches)
}

fn from_hydra_with_search(
    raw: HydraSource,
    games: &[(u32, String)],
    mut matches: HashMap<String, u32>,
    find_matches: impl FnOnce(&[String], &[(u32, String)]) -> Result<Vec<MatchResult>, String>,
) -> SourceCatalog {
    let supported: Vec<_> = raw
        .downloads
        .iter()
        .map(|entry| {
            entry
                .uris
                .iter()
                .filter(|uri| crate::download_selection::supported(uri))
                .cloned()
                .collect::<Vec<_>>()
        })
        .collect();
    let mut manifest = Manifest {
        schema_version: 2,
        name: Some(raw.name.clone()),
        support_game_updates: false,
        generated_at: String::new(),
        verified: Vec::new(),
        unverified: Vec::new(),
    };
    let mut diagnostics = raw.diagnostics.clone();
    diagnostics.unresolved = 0;
    let mut candidates = BTreeMap::new();
    let mut index: HashMap<String, Vec<u32>> = HashMap::new();
    if !raw.downloads.is_empty() {
        for (id, name) in games {
            index.entry(normalized_title(name)).or_default().push(*id);
        }
    }
    let mut unresolved_positions = Vec::new();
    let mut unresolved_titles = Vec::new();
    let mut resolved = Vec::with_capacity(raw.downloads.len());
    for (position, (entry, uris)) in raw.downloads.iter().zip(&supported).enumerate() {
        if uris.is_empty() {
            resolved.push(MatchResult::Unresolved);
            continue;
        }
        let matched = if let Some(&id) = matches.get(&entry.title) {
            MatchResult::Matched(id)
        } else {
            match index
                .get(&normalized_title(&entry.title))
                .map(Vec::as_slice)
            {
                Some([id]) => MatchResult::Matched(*id),
                Some(_) => MatchResult::Ambiguous,
                None => {
                    if !games.is_empty() {
                        unresolved_positions.push(position);
                        unresolved_titles.push(entry.title.clone());
                    }
                    MatchResult::Unresolved
                }
            }
        };
        resolved.push(matched);
    }
    if !unresolved_titles.is_empty() {
        match find_matches(&unresolved_titles, games) {
            Ok(fuzzy) => {
                for (position, matched) in unresolved_positions.into_iter().zip(fuzzy) {
                    resolved[position] = matched;
                }
            }
            Err(error) => diagnostics.reasons.push(error),
        }
    }
    for ((entry, matched), uris) in raw.downloads.iter().zip(resolved).zip(supported) {
        if uris.is_empty() {
            continue;
        }
        let MatchResult::Matched(app_id) = matched else {
            diagnostics.unresolved += 1;
            continue;
        };
        if app_id == 0 {
            diagnostics.unresolved += 1;
            continue;
        }
        matches.insert(entry.title.clone(), app_id);
        let mut stable_uris = uris.clone();
        stable_uris.sort();
        let id = crate::sha256::hex_digest(format!(
            "{}\0{}\0{}",
            entry.title,
            entry.upload_date.as_deref().unwrap_or(""),
            stable_uris.join("\0")
        ));
        let primary = uris[0].clone();
        let std::collections::btree_map::Entry::Vacant(slot) = candidates.entry(id.clone()) else {
            continue;
        };
        slot.insert(uris);
        let published_at = entry
            .upload_date
            .as_ref()
            .filter(|date| chrono::DateTime::parse_from_rfc3339(date).is_ok())
            .cloned();
        manifest.unverified.push(SourceEntry {
            id: Some(id),
            source_id: None,
            steam_app_id: app_id,
            name: entry.title.clone(),
            release: Release {
                version: entry.title.clone(),
                published_at,
            },
            download: Download {
                url: primary,
                mirrors: Vec::new(),
                sha256: None,
                size_bytes: None,
            },
        });
    }
    SourceCatalog {
        format: SourceFormat::Hydra,
        name: Some(raw.name.clone()),
        manifest,
        candidates,
        diagnostics,
        raw_hydra: Some(raw),
        matches,
        misses: HashSet::new(),
    }
}

pub(crate) const MAX_CACHE_BYTES: usize = 2 * hydra_source::MAX_BYTES;

pub(crate) fn encode_cache(source: &SourceCatalog) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct CachedHydra<'a> {
        format: SourceFormat,
        raw_hydra: &'a HydraSource,
        matches: &'a HashMap<String, u32>,
        misses: &'a HashSet<String>,
        diagnostics: &'a ImportDiagnostics,
    }
    let bytes = match &source.raw_hydra {
        Some(raw_hydra) => serde_json::to_vec(&CachedHydra {
            format: SourceFormat::Hydra,
            raw_hydra,
            matches: &source.matches,
            misses: &source.misses,
            diagnostics: &source.diagnostics,
        }),
        None => serde_json::to_vec(&source.manifest),
    }
    .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_CACHE_BYTES {
        return Err("Source cache exceeds the size limit".into());
    }
    Ok(bytes)
}

pub(crate) fn decode_cache(bytes: &[u8]) -> Result<SourceCatalog, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CachedCatalog<'a> {
        format: SourceFormat,
        #[serde(borrow)]
        manifest: Option<&'a RawValue>,
        diagnostics: ImportDiagnostics,
        raw_hydra: Option<HydraSource>,
        matches: HashMap<String, u32>,
        #[serde(default)]
        misses: HashSet<String>,
    }

    if is_native_schema(bytes).map_err(|_| "Invalid source cache JSON")? {
        return parse_native(bytes);
    }
    let source: CachedCatalog<'_> =
        serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if source.format == SourceFormat::Legio {
        let manifest = source.manifest.ok_or("Missing cached Legio manifest")?;
        return parse_native(manifest.get().as_bytes());
    }
    if let Some(manifest) = source.manifest {
        serde_json::from_str::<Manifest>(manifest.get()).map_err(|error| error.to_string())?;
    }
    let raw = source.raw_hydra.ok_or("Missing original Hydra records")?;
    let mut restored = from_hydra(raw, &[], source.matches);
    restored.misses = source.misses;
    restored.diagnostics.reasons = source.diagnostics.reasons;
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_manifest_preserves_name_mirror_order_and_unknown_size_in_cache() {
        let bytes = br#"{"schemaVersion":2,"name":"Legio Community","supportGameUpdates":true,"generatedAt":"2026-10-19T00:00:00Z","verified":[],"unverified":[{"id":"portal","steamAppId":400,"name":"Portal","release":{"version":"1","publishedAt":"2026-10-19T00:00:00Z"},"download":{"url":"https://gofile.io/d/primary","mirrors":["https://example.test/mirror.zip"],"sha256":null,"sizeBytes":null}}]}"#;
        let catalog = parse_source(bytes, &[]).unwrap();
        assert_eq!(catalog.manifest.unverified[0].download.size_bytes, None);
        assert_eq!(
            catalog.candidates["portal"],
            vec![
                "https://gofile.io/d/primary",
                "https://example.test/mirror.zip"
            ]
        );
        let restored = decode_cache(&encode_cache(&catalog).unwrap()).unwrap();
        assert_eq!(catalog.name.as_deref(), Some("Legio Community"));
        assert_eq!(restored.name, catalog.name);
        assert_eq!(restored.candidates, catalog.candidates);
    }

    #[test]
    fn stored_catalog_with_retired_fields_still_decodes() {
        let bytes = br#"{"name":"Publisher","downloads":[{"title":"Portal","uris":["https://example.test/a.zip"]}]}"#;
        let source = parse_source(bytes, &[(400, "Portal".into())]).unwrap();
        let mut stored: serde_json::Value =
            serde_json::from_slice(&encode_cache(&source).unwrap()).unwrap();
        assert!(stored.get("manifest").is_none());
        assert!(stored.get("candidates").is_none());
        stored["manifest"] = serde_json::to_value(&source.manifest).unwrap();
        stored["candidates"] = serde_json::to_value(&source.candidates).unwrap();
        stored["unmatched"] = serde_json::json!(["Nothing"]);
        stored["contentSha256"] = serde_json::json!("ab".repeat(32));
        let restored = decode_cache(&serde_json::to_vec(&stored).unwrap()).unwrap();
        assert_eq!(restored.matches["Portal"], 400);
    }

    #[test]
    fn text_index_imports_release_words_and_preserves_exact_identity() {
        let bytes = br#"{"name":"Publisher","downloads":[{"title":"Machine Human Resource SteamGG Repack","uris":["https://example.test/a.zip"]},{"title":"Portal Stories Mel","uris":["https://example.test/b.zip"]}]}"#;
        let source = parse_source(
            bytes,
            &[
                (1, "Human Resource Machine".into()),
                (2, "Portal".into()),
                (3, "Portal Stories Mel".into()),
            ],
        )
        .unwrap();
        assert_eq!(source.manifest.unverified.len(), 2);
        assert_eq!(source.manifest.unverified[0].steam_app_id, 1);
        assert_eq!(source.manifest.unverified[1].steam_app_id, 3);
        assert!(source.manifest.verified.is_empty());
        let cached = decode_cache(&encode_cache(&source).unwrap()).unwrap();
        assert_eq!(cached.manifest.unverified[0].steam_app_id, 1);
    }

    #[test]
    fn cache_roundtrip_preserves_unverified_origin_and_unknown_metadata() {
        let bytes = br#"{"name":"SteamGG","downloads":[{"title":"Portal v1.0","uris":["https://gofile.io/d/test","https://example.test/file.zip"]}]}"#;
        let games = vec![(400, "Portal".to_owned())];
        let source = parse_source(bytes, &games).unwrap();
        assert!(source.manifest.verified.is_empty());
        assert!(!source.manifest.support_game_updates);
        assert_eq!(source.manifest.unverified.len(), 1);
        assert_eq!(source.manifest.unverified[0].download.size_bytes, None);
        assert_eq!(source.manifest.unverified[0].release.published_at, None);
        let cached = decode_cache(&encode_cache(&source).unwrap()).unwrap();
        assert_eq!(cached.name.as_deref(), Some("SteamGG"));
        assert_eq!(source.diagnostics.unresolved, 0);
        assert_eq!(cached.manifest.unverified[0].steam_app_id, 400);
        assert_eq!(cached.manifest.unverified[0].name, "Portal v1.0");
        assert_eq!(cached.candidates.values().next().unwrap().len(), 2);
        assert!(cached.manifest.verified.is_empty());
    }

    #[test]
    fn same_label_with_different_links_has_distinct_release_ids() {
        let source = parse_source(br#"{"name":"Publisher","downloads":[{"title":"Portal","uris":["https://example.test/a.zip"]},{"title":"Portal","uris":["https://example.test/b.zip"]}]}"#, &[(400, "Portal".into())]).unwrap();
        assert_ne!(
            source.manifest.unverified[0].id,
            source.manifest.unverified[1].id
        );
        assert_eq!(source.candidates.len(), 2);
    }

    #[test]
    fn imports_json_with_bom_and_explains_html() {
        let mut json = vec![0xef, 0xbb, 0xbf];
        json.extend_from_slice(br#"{"name":"Publisher","downloads":[]}"#);
        assert!(parse_source(&json, &[]).is_ok());
        let Err(error) = parse_source(b" \n<!doctype html>", &[]) else {
            panic!("HTML should fail catalog parsing")
        };
        assert!(error.contains("web page"));
    }

    #[test]
    fn malformed_native_documents_never_fall_back_to_hydra() {
        assert!(
            parse_source(br#"{"schemaVersion":99,"name":"Fake","downloads":[]}"#, &[]).is_err()
        );
    }
}
