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
    collections::{BTreeMap, HashMap},
    fmt,
};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceFormat {
    #[default]
    Legio,
    Hydra,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceCatalog {
    pub format: SourceFormat,
    pub name: Option<String>,
    pub manifest: Manifest,
    pub candidates: BTreeMap<String, Vec<String>>,
    pub diagnostics: ImportDiagnostics,
    pub raw_hydra: Option<HydraSource>,
    pub matches: HashMap<String, u32>,
}

impl SourceCatalog {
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
    mut raw: HydraSource,
    games: &[(u32, String)],
    mut matches: HashMap<String, u32>,
    find_matches: impl FnOnce(&[String], &[(u32, String)]) -> Result<Vec<MatchResult>, String>,
) -> SourceCatalog {
    for entry in &mut raw.downloads {
        entry
            .uris
            .retain(|uri| crate::download_selection::supported(uri));
    }
    raw.downloads.retain(|entry| !entry.uris.is_empty());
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
    for (position, entry) in raw.downloads.iter().enumerate() {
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
    for (entry, matched) in raw.downloads.iter().zip(resolved) {
        let MatchResult::Matched(app_id) = matched else {
            diagnostics.unresolved += 1;
            continue;
        };
        if app_id == 0 {
            diagnostics.unresolved += 1;
            continue;
        }
        matches.insert(entry.title.clone(), app_id);
        let mut stable_uris = entry.uris.clone();
        stable_uris.sort();
        let id = crate::sha256::hex_digest(format!(
            "{}\0{}\0{}",
            entry.title,
            entry.upload_date.as_deref().unwrap_or(""),
            stable_uris.join("\0")
        ));
        candidates.insert(id.clone(), entry.uris.clone());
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
                url: entry.uris[0].clone(),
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
    }
}

pub(crate) const MAX_CACHE_BYTES: usize = 2 * hydra_source::MAX_BYTES;

pub(crate) fn encode_cache(source: &SourceCatalog) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(source).map_err(|error| error.to_string())?;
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
        #[serde(rename = "name")]
        _name: Option<String>,
        #[serde(borrow)]
        manifest: &'a RawValue,
        #[serde(rename = "candidates")]
        _candidates: BTreeMap<String, Vec<String>>,
        diagnostics: ImportDiagnostics,
        raw_hydra: Option<HydraSource>,
        matches: HashMap<String, u32>,
    }

    if is_native_schema(bytes).map_err(|_| "Invalid source cache JSON")? {
        return parse_native(bytes);
    }
    let source: CachedCatalog<'_> =
        serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if source.format == SourceFormat::Legio {
        return parse_native(source.manifest.get().as_bytes());
    }
    // Hydra manifests are rebuilt from the original records, but their cached shape still matters.
    serde_json::from_str::<Manifest>(source.manifest.get()).map_err(|error| error.to_string())?;
    let raw = source.raw_hydra.ok_or("Missing original Hydra records")?;
    let mut restored = from_hydra(raw, &[], source.matches);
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
        assert_eq!(catalog.name.as_deref(), Some("Legio Community"));
        for restored in [
            decode_cache(bytes).unwrap(),
            decode_cache(&encode_cache(&catalog).unwrap()).unwrap(),
        ] {
            assert_eq!(restored.name, catalog.name);
            assert_eq!(restored.candidates, catalog.candidates);
        }
        let mut invalid = catalog;
        invalid.manifest.unverified[0].steam_app_id = 0;
        let error = decode_cache(&encode_cache(&invalid).unwrap())
            .err()
            .unwrap();
        assert_eq!(error, "unverified[0].steamAppId: must be positive");
    }

    #[test]
    fn stored_catalog_with_retired_fields_still_decodes() {
        let bytes = br#"{"name":"Publisher","downloads":[{"title":"Portal","uris":["https://example.test/a.zip"]}]}"#;
        let source = parse_source(bytes, &[(400, "Portal".into())]).unwrap();
        let mut stored: serde_json::Value =
            serde_json::from_slice(&encode_cache(&source).unwrap()).unwrap();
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
    fn empty_inputs_skip_fuzzy_search() {
        let games = [(400, "Portal".into())];
        let empty = hydra_source::parse(br#"{"name":"Publisher","downloads":[]}"#).unwrap();
        let one = hydra_source::parse(br#"{"name":"Publisher","downloads":[{"title":"Portal","uris":["https://example.test/a.zip"]}]}"#).unwrap();
        for (raw, games, unresolved) in [(empty, games.as_slice(), 0), (one, &[][..], 1)] {
            let catalog = from_hydra_with_search(raw, games, HashMap::new(), |_, _| {
                panic!("Empty search input must not reach FlexSearch")
            });
            assert!(catalog.manifest.unverified.is_empty());
            assert_eq!(catalog.diagnostics.unresolved, unresolved);
            assert!(catalog.diagnostics.reasons.is_empty());
        }
    }

    #[test]
    fn fuzzy_search_only_receives_unresolved_titles() {
        let raw = hydra_source::parse(
            br#"{"name":"Publisher","downloads":[
            {"title":"Cached Game Repack","uris":["https://example.test/a.zip"]},
            {"title":"Fuzzy Game Repack","uris":["https://example.test/b.zip"]},
            {"title":"PORTAL","uris":["https://example.test/c.zip"]},
            {"title":"Fuzzy Game Repack","uris":["https://example.test/d.zip"]},
            {"title":"Tie","uris":["https://example.test/e.zip"]},
            {"title":"Zero","uris":["https://example.test/f.zip"]},
            {"title":"Zero Exact","uris":["https://example.test/g.zip"]}
        ]}"#,
        )
        .unwrap();
        let games = [
            (1, "Cached Game".into()),
            (2, "Fuzzy Game".into()),
            (400, "Portal".into()),
            // FlexSearch would deduplicate this ID, but the exact index treats it as a tie.
            (5, "Tie".into()),
            (5, "TIE".into()),
            (6, "Zero".into()),
            (0, "Zero Exact".into()),
        ];
        let cached = HashMap::from([("Cached Game Repack".into(), 9), ("Zero".into(), 0)]);
        let catalog = from_hydra_with_search(raw, &games, cached, |titles, games| {
            assert_eq!(titles, ["Fuzzy Game Repack", "Fuzzy Game Repack"]);
            crate::source_search::find_matches(titles, games)
        });
        let entries = &catalog.manifest.unverified;
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.steam_app_id)
                .collect::<Vec<_>>(),
            [9, 2, 400, 2]
        );
        assert_ne!(entries[1].id, entries[3].id);
        assert_eq!(entries[1].download.url, "https://example.test/b.zip");
        assert_eq!(entries[3].download.url, "https://example.test/d.zip");
        assert_eq!(catalog.diagnostics.unresolved, 3);
    }

    #[test]
    fn cache_preserves_diagnostics_and_search_warning() {
        let raw = hydra_source::parse(br#"{"name":"Publisher","downloads":[null,{"title":"Paid","uris":["https://real-debrid.com/d/test"]},{"title":"Portal","uris":["https://example.test/a.zip"]}]}"#).unwrap();
        let catalog =
            from_hydra_with_search(raw, &[(1, "Other".into())], HashMap::new(), |_, _| {
                Err("Search unavailable".into())
            });
        let restored = decode_cache(&encode_cache(&catalog).unwrap()).unwrap();
        assert_eq!(restored.diagnostics.rejected, 1);
        assert_eq!(restored.diagnostics.unsupported, 1);
        assert_eq!(restored.diagnostics.unresolved, 1);
        assert_eq!(
            restored.diagnostics.reasons,
            ["Record 0: invalid title or URI list", "Search unavailable"]
        );
    }

    #[test]
    fn malformed_native_documents_never_fall_back_to_hydra() {
        for bytes in [
            br#"{"schemaVersion":99,"name":"Fake","downloads":[]}"#.as_slice(),
            br#"{"name":"Fake","downloads":[],"schema\u0056ersion":null}"#,
        ] {
            assert!(is_native_schema(bytes).unwrap());
            assert!(parse_source(bytes, &[]).is_err());
            assert!(decode_cache(bytes).is_err());
        }
    }

    #[test]
    fn schema_detection_checks_the_whole_object() {
        let nested = br#"{"name":"Publisher","downloads":[],"nested":{"schemaVersion":2}}"#;
        assert!(!is_native_schema(nested).unwrap());
        assert_eq!(
            parse_source(nested, &[]).unwrap().format,
            SourceFormat::Hydra
        );
        assert!(is_native_schema(br#"{"schemaVersion":2} false"#).is_err());
        assert!(is_native_schema(br#"{"downloads":[}"#).is_err());
    }
}
