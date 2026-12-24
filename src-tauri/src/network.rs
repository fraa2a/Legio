use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::diagnostics::{Diagnostics, Operation, RequestLog};

const CONNECT_TIMEOUT_SECONDS: u64 = 15;
const READ_TIMEOUT_SECONDS: u64 = 30;
const REQUEST_TIMEOUT_SECONDS: u64 = 60;
const CONNECTIVITY_URL: &str = "https://store.steampowered.com/";
const HYDRA_SEARCH_URL: &str = "https://hydra-api-us-east-1.losbroxas.org/catalogue/search";
const HYDRA_HOST: &str = "hydra-api-us-east-1.losbroxas.org";
const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const STEAM_DETAILS_URL: &str = "https://store.steampowered.com/api/appdetails";
const MAX_ASSET_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const SOURCE_LOOKUP_CONCURRENCY: usize = 16;
const SOURCE_LOOKUP_RETRIES: u32 = 3;
const SOURCE_LOOKUP_RETRY_BASE_DELAY: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NetworkError {
    Timeout,
    Transport { message: String },
    Http { status: u16 },
    TooLarge,
}

impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => f.write_str("the request timed out"),
            Self::Transport { message } => f.write_str(message),
            Self::Http { status } => write!(f, "HTTP {status}"),
            Self::TooLarge => f.write_str("the response is too large"),
        }
    }
}

impl From<reqwest::Error> for NetworkError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport {
                message: error.without_url().to_string(),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NetworkStatus {
    Unknown,
    Online,
}

/// Validators of a fetched source catalog, sent back to ask whether it changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceValidators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

pub(crate) enum SourceFetch {
    Modified {
        bytes: Vec<u8>,
        validators: SourceValidators,
    },
    NotModified,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectivityCheck {
    pub status: NetworkStatus,
    pub detail: Option<String>,
}
#[derive(Clone)]
pub struct NetworkState {
    client: reqwest::Client,
    source_client: reqwest::Client,
    steamgriddb_client: reqwest::Client,
    status: Arc<Mutex<NetworkStatus>>,
    diagnostics: Diagnostics,
    source_lookup_slots: Arc<tokio::sync::Semaphore>,
}

impl NetworkState {
    pub fn new(version: &str, diagnostics: Diagnostics) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(CONNECT_TIMEOUT_SECONDS))
            .read_timeout(std::time::Duration::from_secs(READ_TIMEOUT_SECONDS))
            .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECONDS))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 3 && is_approved_redirect(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .user_agent(format!("Legio/{version}"))
            .build()
            .map_err(|error| format!("could not initialize the network client: {error}"))?;
        let source_client = crate::download_resolver::client_builder()
            .connect_timeout(std::time::Duration::from_secs(CONNECT_TIMEOUT_SECONDS))
            .read_timeout(std::time::Duration::from_secs(READ_TIMEOUT_SECONDS))
            .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECONDS))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() <= 3 && is_source_destination(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .https_only(true)
            .user_agent(format!("Legio/{version}"))
            .build()
            .map_err(|error| format!("Could not initialize source client: {error}"))?;
        // The API key is sent only to hosts the caller validated, so redirects are never followed.
        let steamgriddb_client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(CONNECT_TIMEOUT_SECONDS))
            .read_timeout(std::time::Duration::from_secs(READ_TIMEOUT_SECONDS))
            .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECONDS))
            .redirect(reqwest::redirect::Policy::none())
            .https_only(true)
            .user_agent(format!("Legio/{version}"))
            .build()
            .map_err(|error| format!("Could not initialize SteamGridDB client: {error}"))?;
        Ok(Self {
            client,
            source_client,
            steamgriddb_client,
            status: Arc::new(Mutex::new(NetworkStatus::Unknown)),
            diagnostics,
            source_lookup_slots: Arc::new(tokio::sync::Semaphore::new(SOURCE_LOOKUP_CONCURRENCY)),
        })
    }
    pub fn status(&self) -> Result<NetworkStatus, String> {
        self.status
            .lock()
            .map(|status| *status)
            .map_err(|_| "network status lock was poisoned".to_owned())
    }

    pub async fn hydra_search(&self, body: Vec<u8>) -> Result<Vec<u8>, NetworkError> {
        self.post_catalog(HYDRA_SEARCH_URL, body).await
    }

    pub(crate) async fn source_title_search(&self, body: Vec<u8>) -> Result<Vec<u8>, String> {
        let _permit = self
            .source_lookup_slots
            .acquire()
            .await
            .map_err(|_| "Catalog lookup is unavailable")?;
        self.hydra_search(body)
            .await
            .map_err(|error| format!("Catalog lookup failed: {error}"))
    }

    /// Runs `attempt` again after a growing wait (base delay times the retry number)
    /// until it succeeds or the retries are spent, then returns the last error.
    pub(crate) async fn retry_source_lookup<T, E, F, Fut>(mut attempt: F) -> Result<T, E>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, E>>,
    {
        let mut retry = 0;
        loop {
            match attempt().await {
                Err(_) if retry < SOURCE_LOOKUP_RETRIES => {
                    retry += 1;
                    tokio::time::sleep(SOURCE_LOOKUP_RETRY_BASE_DELAY * retry).await;
                }
                result => return result,
            }
        }
    }

    pub async fn steam_details(
        &self,
        app_id: u32,
        language: crate::locale::LanguagePreference,
    ) -> Result<Vec<u8>, NetworkError> {
        self.get_steam_details(STEAM_DETAILS_URL, app_id, language)
            .await
    }

    pub async fn protondb_summary(&self, app_id: u32) -> Result<Vec<u8>, NetworkError> {
        self.get(
            &crate::protondb::summary_url(app_id),
            crate::protondb::MAX_SUMMARY_BYTES,
            Operation::ProtonDb,
        )
        .await
    }

    pub async fn steam_asset(&self, url: &str) -> Result<Vec<u8>, NetworkError> {
        self.get(url, MAX_ASSET_BYTES, Operation::SteamAsset).await
    }

    /// Fetches a source catalog. With `validators` from an earlier response of the same
    /// URL, an unchanged catalog answers [`SourceFetch::NotModified`] without a body.
    pub(crate) async fn legio_source(
        &self,
        url: &str,
        validators: Option<&SourceValidators>,
    ) -> Result<SourceFetch, NetworkError> {
        let mut log = self.diagnostics.request(Operation::LegioSource);
        let result = async {
            let url = crate::legio_source::validate_manifest_url(url)
                .map_err(|error| NetworkError::Transport { message: error.to_string() })?;
            if !is_source_destination(&url) {
                return Err(NetworkError::Transport {
                    message: "The catalog URL must point to a public HTTPS host".into(),
                });
            }
            let mut request = self.source_client.get(url);
            if let Some(validators) = validators {
                if let Some(etag) = validators.etag.as_deref() {
                    request = request.header(reqwest::header::IF_NONE_MATCH, etag);
                }
                if let Some(modified) = validators.last_modified.as_deref() {
                    request = request.header(reqwest::header::IF_MODIFIED_SINCE, modified);
                }
            }
            let response = request.send().await?;
            log.set_status(response.status().as_u16());
            if validators.is_some() && response.status() == reqwest::StatusCode::NOT_MODIFIED {
                return Ok(SourceFetch::NotModified);
            }
            if response.headers().get("cf-mitigated").is_some_and(|value| value == "challenge") {
                return Err(NetworkError::Transport {
                    message: "The source requires a browser challenge. Import a local copy of its JSON catalog.".into(),
                });
            }
            if response.status().is_redirection() {
                return Err(NetworkError::Transport {
                    message: "The catalog redirect is invalid or exceeds the redirect limit".into(),
                });
            }
            if response.status().is_success()
                && response.headers().get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|kind| kind.to_ascii_lowercase().starts_with("text/html"))
            {
                return Err(NetworkError::Transport {
                    message: "The source returned a web page. Use a direct JSON URL or import a local JSON file.".into(),
                });
            }
            let header = |name: reqwest::header::HeaderName| {
                response
                    .headers()
                    .get(name)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
            };
            let validators = SourceValidators {
                etag: header(reqwest::header::ETAG),
                last_modified: header(reqwest::header::LAST_MODIFIED),
            };
            let bytes =
                Self::read_bounded_to(response, crate::hydra_source::MAX_BYTES, &mut log).await?;
            Ok(SourceFetch::Modified { bytes, validators })
        }
        .await;
        log.finish(&result);
        result
    }

    /// Authenticated SteamGridDB API call. `url` must come from `steamgriddb::api_url`.
    pub(crate) async fn steamgriddb_api(
        &self,
        url: &reqwest::Url,
        key: &str,
    ) -> Result<Vec<u8>, NetworkError> {
        let mut log = self.diagnostics.request(Operation::SteamGridDb);
        let result = async {
            let response = self
                .steamgriddb_client
                .get(url.clone())
                .bearer_auth(key)
                .send()
                .await?;
            Self::read_bounded_to(response, crate::steamgriddb::MAX_API_BYTES, &mut log).await
        }
        .await;
        log.finish(&result);
        result
    }

    /// Downloads an image from an already validated SteamGridDB CDN URL. The key is not sent.
    pub(crate) async fn steamgriddb_image(
        &self,
        url: &reqwest::Url,
        limit: usize,
    ) -> Result<Vec<u8>, NetworkError> {
        let mut log = self.diagnostics.request(Operation::SteamGridDb);
        let result = async {
            let response = self.steamgriddb_client.get(url.clone()).send().await?;
            Self::read_bounded_to(response, limit, &mut log).await
        }
        .await;
        log.finish(&result);
        result
    }

    pub async fn changelog(&self) -> Result<Vec<u8>, NetworkError> {
        self.get(
            crate::changelog::URL,
            crate::changelog::MAX_BYTES,
            Operation::Changelog,
        )
        .await
    }

    async fn get(
        &self,
        url: &str,
        limit: usize,
        operation: Operation,
    ) -> Result<Vec<u8>, NetworkError> {
        let first = self.get_once(url, limit, operation).await;
        if !matches!(first, Err(NetworkError::Transport { .. })) {
            return first;
        }
        self.get_once(url, limit, operation).await
    }

    async fn get_once(
        &self,
        url: &str,
        limit: usize,
        operation: Operation,
    ) -> Result<Vec<u8>, NetworkError> {
        let mut log = self.diagnostics.request(operation);
        let result = async {
            let response = self.client.get(url).send().await?;
            Self::read_bounded_to(response, limit, &mut log).await
        }
        .await;
        log.finish(&result);
        result
    }

    async fn get_steam_details(
        &self,
        url: &str,
        app_id: u32,
        language: crate::locale::LanguagePreference,
    ) -> Result<Vec<u8>, NetworkError> {
        self.get(
            &format!("{url}?appids={app_id}&l={}", language.steam()),
            MAX_CATALOG_BYTES,
            Operation::SteamDetails,
        )
        .await
    }

    // Dropping this future cancels the request and body read without background work.
    async fn post_catalog(&self, url: &str, body: Vec<u8>) -> Result<Vec<u8>, NetworkError> {
        let mut log = self.diagnostics.request(Operation::HydraSearch);
        let result = async {
            let response = self
                .client
                .post(url)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body)
                .send()
                .await?;
            Self::read_bounded_to(response, MAX_CATALOG_BYTES, &mut log).await
        }
        .await;
        log.finish(&result);
        result
    }

    pub(crate) async fn read_bounded_to(
        mut response: reqwest::Response,
        limit: usize,
        log: &mut RequestLog<'_>,
    ) -> Result<Vec<u8>, NetworkError> {
        log.set_status(response.status().as_u16());
        if !response.status().is_success() {
            return Err(NetworkError::Http {
                status: response.status().as_u16(),
            });
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err(NetworkError::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            log.set_response_bytes(bytes.len().saturating_add(chunk.len()));
            if chunk.len() > limit - bytes.len() {
                return Err(NetworkError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        log.set_response_bytes(bytes.len());
        Ok(bytes)
    }

    pub async fn check_connectivity(&self) -> ConnectivityCheck {
        self.check_connectivity_at(CONNECTIVITY_URL).await
    }

    async fn check_connectivity_at(&self, url: &str) -> ConnectivityCheck {
        let mut log = self.diagnostics.request(Operation::SteamConnectivity);
        let result = self
            .client
            .get(url)
            .send()
            .await
            .map_err(NetworkError::from)
            .and_then(|response| {
                log.set_status(response.status().as_u16());
                if response.status().is_success() {
                    Ok(())
                } else {
                    Err(NetworkError::Http {
                        status: response.status().as_u16(),
                    })
                }
            });
        log.finish(&result);
        match result {
            Ok(()) => self.update(NetworkStatus::Online, None),
            Err(error) => {
                let detail = match error {
                    NetworkError::Timeout => "Steam connectivity check timed out.".to_owned(),
                    NetworkError::Transport { message } => {
                        format!("Could not reach Steam: {message}")
                    }
                    NetworkError::Http { status } => {
                        format!("Steam connectivity check returned HTTP {status}.")
                    }
                    NetworkError::TooLarge => {
                        "Steam connectivity response was too large.".to_owned()
                    }
                };
                self.update(NetworkStatus::Unknown, Some(detail))
            }
        }
    }

    fn update(&self, status: NetworkStatus, detail: Option<String>) -> ConnectivityCheck {
        match self.status.lock() {
            Ok(mut current) => *current = status,
            Err(_) => {
                return ConnectivityCheck {
                    status: NetworkStatus::Unknown,
                    detail: Some("network status lock was poisoned".to_owned()),
                };
            }
        }
        ConnectivityCheck { status, detail }
    }
}

pub(crate) fn is_steam_asset_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.host_str().is_some_and(|host| {
            [
                "steamstatic.com",
                "steamusercontent.com",
                "steampowered.com",
            ]
            .iter()
            .any(|domain| {
                host == *domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
        })
}

fn is_source_destination(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && crate::public_address::is_public_host(url)
}

fn is_approved_redirect(url: &reqwest::Url) -> bool {
    is_steam_asset_url(url)
        || (url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.host_str() == Some(HYDRA_HOST))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
        thread,
        time::Duration,
    };

    #[tokio::test(start_paused = true)]
    async fn retry_waits_grow_then_succeed() {
        let start = tokio::time::Instant::now();
        let mut calls = 0;
        let result = NetworkState::retry_source_lookup(|| {
            calls += 1;
            let ok = calls == 4;
            async move { if ok { Ok(()) } else { Err("down") } }
        })
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 4);
        assert_eq!(start.elapsed(), Duration::from_secs(15 + 30 + 45));
    }

    fn logged_state() -> (NetworkState, std::path::PathBuf) {
        let directory =
            std::env::temp_dir().join(format!("legio-network-test-{}", uuid::Uuid::new_v4()));
        let state = NetworkState::new("0.1.0", Diagnostics::new(Ok(directory.clone()))).unwrap();
        (state, directory)
    }

    fn read_log(state: &NetworkState, directory: &std::path::Path) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while state.diagnostics.status().pending_records != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "log writer did not finish"
            );
            thread::sleep(Duration::from_millis(5));
        }
        std::fs::read_to_string(directory.join("network.jsonl")).unwrap()
    }

    fn server(response: Vec<u8>) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/catalogue/search", listener.local_addr().unwrap());
        let thread = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            let length: usize = request
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "0".to_owned())
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            // Early rejection can close the socket before all oversized bytes are sent.
            let _ = stream.write_all(&response);
            request + &String::from_utf8(body).unwrap()
        });
        (url, thread)
    }

    #[test]
    fn sends_anonymous_json_with_truthful_user_agent() {
        let (url, server) =
            server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec());
        let (state, directory) = logged_state();
        let bytes = tauri::async_runtime::block_on(
            state.post_catalog(&url, br#"{"title":"Portal","take":50,"skip":0}"#.to_vec()),
        )
        .unwrap();
        assert_eq!(bytes, b"{}");
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /catalogue/search HTTP/1.1"));
        assert!(request.contains("user-agent: Legio/0.1.0\r\n"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        assert!(!request.to_ascii_lowercase().contains("cookie:"));
        assert!(request.ends_with(r#"{"title":"Portal","take":50,"skip":0}"#));
        let log = read_log(&state, &directory);
        let record: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
        assert_eq!(record["operation"], "hydra_search");
        assert_eq!(record["outcome"], "success");
        assert_eq!(record["status"], 200);
        assert_eq!(record["response_bytes"], 2);
        assert!(!log.contains("Portal"));
        assert!(!log.contains("catalogue/search"));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn retries_one_closed_connection_on_gets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/asset", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (dropped, _) = listener.accept().unwrap();
            drop(dropped);
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        });
        let (state, directory) = logged_state();
        let bytes = tauri::async_runtime::block_on(state.steam_asset(&url)).unwrap();
        assert_eq!(bytes, b"{}");
        server.join().unwrap();
        let log = read_log(&state, &directory);
        let records = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["outcome"], "transport");
        assert_eq!(records[1]["outcome"], "success");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_http_errors_and_both_declared_and_streamed_oversize() {
        let mut chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        chunked.extend_from_slice(format!("{:x}\r\n", MAX_CATALOG_BYTES + 1).as_bytes());
        chunked.resize(chunked.len() + MAX_CATALOG_BYTES + 1, b'x');
        chunked.extend_from_slice(b"\r\n0\r\n\r\n");
        for (response, expected) in [
            (
                b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n".to_vec(),
                NetworkError::Http { status: 429 },
            ),
            (
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    MAX_CATALOG_BYTES + 1
                )
                .into_bytes(),
                NetworkError::TooLarge,
            ),
            (chunked, NetworkError::TooLarge),
        ] {
            let (url, server) = server(response);
            let (state, directory) = logged_state();
            assert_eq!(
                tauri::async_runtime::block_on(state.post_catalog(&url, b"{}".to_vec()))
                    .unwrap_err(),
                expected
            );
            server.join().unwrap();
            let log = read_log(&state, &directory);
            let record: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
            assert_eq!(
                record["status"],
                if matches!(&expected, NetworkError::Http { .. }) {
                    429
                } else {
                    200
                }
            );
            assert_eq!(
                record["outcome"],
                if matches!(&expected, NetworkError::Http { .. }) {
                    "http"
                } else {
                    "too_large"
                }
            );
            std::fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn dropping_request_future_cancels_pending_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/catalogue/search", listener.local_addr().unwrap());
        let (received, wait_received) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut buffer = [0; 4096];
            assert!(stream.read(&mut buffer).unwrap() > 0);
            received.send(()).unwrap();
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(error) => panic!("cancelled request kept connection open: {error}"),
                }
            }
        });
        let (state, directory) = logged_state();
        let diagnostics = state.diagnostics.clone();
        let task =
            tauri::async_runtime::spawn(
                async move { state.post_catalog(&url, b"{}".to_vec()).await },
            );
        wait_received.recv_timeout(Duration::from_secs(3)).unwrap();
        task.abort();
        assert!(tauri::async_runtime::block_on(task).is_err());
        server.join().unwrap();
        let state = NetworkState::new("0.1.0", diagnostics).unwrap();
        let log = read_log(&state, &directory);
        let records = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["outcome"], "cancelled");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn classifies_timeout_and_connection_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/catalogue/search", listener.local_addr().unwrap());
        let (release, wait_release) = mpsc::channel();
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            wait_release.recv_timeout(Duration::from_secs(3)).unwrap();
        });
        let (mut state, directory) = logged_state();
        state.client = reqwest::Client::builder()
            .timeout(Duration::from_millis(50))
            .build()
            .unwrap();
        assert_eq!(
            tauri::async_runtime::block_on(state.post_catalog(&url, b"{}".to_vec())).unwrap_err(),
            NetworkError::Timeout
        );
        release.send(()).unwrap();
        server.join().unwrap();
        // Windows retries a refused loopback connection for about two seconds.
        state.client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        assert!(matches!(
            tauri::async_runtime::block_on(state.post_catalog(&url, b"{}".to_vec())),
            Err(NetworkError::Transport { .. })
        ));
        let log = read_log(&state, &directory);
        let outcomes = log
            .lines()
            .map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["outcome"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(outcomes, ["timeout", "transport"]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn source_redirects_require_public_https() {
        for url in [
            "http://example.test/catalog.json",
            "https://192.168.1.1/catalog.json",
            "https://localhost/catalog.json",
            "https://user@example.test/catalog.json",
        ] {
            assert!(!is_source_destination(&reqwest::Url::parse(url).unwrap()));
        }
        assert!(is_source_destination(
            &reqwest::Url::parse("https://cdn.example.test/catalog.json").unwrap()
        ));
    }

    #[test]
    fn redirects_only_to_approved_https_hosts() {
        for url in [
            "http://store.steampowered.com/image.jpg",
            "https://steamstatic.com.evil.test/image.jpg",
            "https://evil.test/image.jpg",
            "https://user@steamstatic.com/image.jpg",
        ] {
            assert!(!is_approved_redirect(&reqwest::Url::parse(url).unwrap()));
        }
        assert!(is_approved_redirect(
            &reqwest::Url::parse("https://cdn.steamstatic.com/image.jpg").unwrap()
        ));
        assert!(is_approved_redirect(
            &reqwest::Url::parse(HYDRA_SEARCH_URL).unwrap()
        ));

        let (url, server) = server(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec());
        let state = NetworkState::new("0.1.0", Diagnostics::new(Err("test".into()))).unwrap();
        assert_eq!(
            tauri::async_runtime::block_on(state.steam_asset(&url)).unwrap_err(),
            NetworkError::Http { status: 302 }
        );
        server.join().unwrap();
    }
}
