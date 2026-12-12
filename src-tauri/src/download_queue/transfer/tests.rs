use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::AtomicBool,
    thread,
};

use rusqlite::params;
use tauri::Manager;
use uuid::Uuid;

use super::*;
use crate::{
    database::{Database, DatabaseState, database_error},
    download_queue::{
        DownloadJob, DownloadQueueState, DownloadStatus, PartProgress, clean_cancelled, run_queue,
        staging::stage_one,
        store::{claim, finish, list, recover},
        test_support::*,
        transfer_job,
    },
};

#[tokio::test]
async fn cancellation_interrupts_a_silent_response_and_is_not_lost_before_waiting() {
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let pending = interruptible_response(
        &mut stopped,
        std::future::pending::<Result<(), reqwest::Error>>(),
    );
    let cancel = async {
        tokio::task::yield_now().await;
        stop.send_replace(true);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(pending, cancel)
    })
    .await
    .unwrap();
    assert!(matches!(result.unwrap_err(), TransferError::Stopped));
    assert!(
        interruptible_response(
            &mut stopped,
            std::future::pending::<Result<(), reqwest::Error>>()
        )
        .await
        .is_err()
    );
}

#[test]
fn resolver_failures_map_to_retry_decisions() {
    let network = TransferError::from(ResolveError::Network("reset".into()));
    assert!(matches!(&network, TransferError::Network(_)));
    assert_eq!(network.to_string(), "Network: reset");
    let server = TransferError::from(ResolveError::Http(StatusCode::SERVICE_UNAVAILABLE));
    assert!(matches!(&server, TransferError::Server(_)));
    assert_eq!(server.to_string(), "HTTP 503");
    for error in [
        ResolveError::Http(StatusCode::NOT_FOUND),
        ResolveError::Link("The download link returned a web page".into()),
    ] {
        assert!(matches!(TransferError::from(error), TransferError::Link(_)));
    }
}

#[test]
fn ordered_mirrors_retry_three_times_then_discard_partial_bytes_before_fallback() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let first = format!("http://{}/first", listener.local_addr().unwrap());
    let second = format!("http://{}/second", listener.local_addr().unwrap());
    let payload = b"PK\x03\x04second-archive";
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut requests = Vec::new();
        for index in 0..6 {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("Mirror request {index} was not received: {error}"),
                }
            };
            // Windows sockets inherit the listener's non-blocking mode.
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap().to_lowercase();
            if index < 4 {
                assert!(request.starts_with("get /first "));
                let offset = request
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|value| value.split('-').next())
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(0);
                let remaining = 10 - offset;
                let range = if offset > 0 {
                    format!("Content-Range: bytes {offset}-9/10\r\n")
                } else {
                    String::new()
                };
                let status = if offset > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                socket.write_all(format!("HTTP/1.1 {status}\r\n{range}ETag: \"first\"\r\nContent-Length: {remaining}\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
                socket
                    .write_all(&b"bad"[..remaining.saturating_sub(1).min(3)])
                    .unwrap();
            } else {
                assert!(request.starts_with("get /second "));
                if index == 5 {
                    assert!(
                        !request.contains("range:"),
                        "a different mirror starts from byte zero"
                    );
                }
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len()).as_bytes()).unwrap();
                socket.write_all(payload).unwrap();
            }
            requests.push(request);
        }
        requests
    });
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let plan =
        crate::download_selection::MirrorPlan::new(vec![first.clone(), second.clone()], None);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2,mirror_plan=?3,published_size_bytes=NULL WHERE id=?1",
                    params![job.id, first, serde_json::to_string(&plan).unwrap()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let database = std::sync::Arc::new(database);
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    assert_eq!(
        fs::read(queue.path(&job.id, "archive").unwrap()).unwrap(),
        payload
    );
    let saved = list(&database).unwrap().remove(0);
    assert_eq!(saved.url, second);
    assert_eq!(saved.size_bytes, payload.len() as u64);
    assert_eq!(server.join().unwrap().len(), 6);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn offline_network_error_keeps_the_mirror_and_partial_file() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let first = format!("http://{}/first", listener.local_addr().unwrap());
    let second = format!("http://{}/second", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        // The connection drops after 3 of 10 bytes.
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nbad")
            .unwrap();
    });
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let plan = crate::download_selection::MirrorPlan::new(vec![first.clone(), second], None);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2,size_bytes=10,mirror_plan=?3,published_size_bytes=NULL WHERE id=?1",
                    params![job.id, first, serde_json::to_string(&plan).unwrap()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let database = std::sync::Arc::new(database);
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    let result = tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        || std::future::ready(false),
    ));
    server.join().unwrap();
    assert!(
        matches!(result, Err(TransferError::Network(_))),
        "{result:?}"
    );
    assert!(queue.path(&job.id, "part").unwrap().is_file());
    let saved: crate::download_selection::MirrorPlan = database
        .with_connection(|connection| {
            connection
                .query_row(
                    "SELECT mirror_plan FROM downloads WHERE id=?1",
                    [&job.id],
                    |row| row.get::<_, String>(0),
                )
                .map_err(database_error)
        })
        .map(|plan| serde_json::from_str(&plan).unwrap())
        .unwrap();
    assert_eq!((saved.index, saved.failures), (0, 0));
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn exhausting_all_mirrors_marks_the_job_failed_without_an_automatic_waiting_loop() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let first = format!("http://{}/first", listener.local_addr().unwrap());
    let second = format!("http://{}/second", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut paths = Vec::new();
        for _ in 0..8 {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("Expected mirror retry: {error}"),
                }
            };
            // Windows sockets inherit the listener's non-blocking mode.
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            paths.push(
                String::from_utf8(request)
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .to_owned(),
            );
            socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        }
        paths
    });
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let plan = crate::download_selection::MirrorPlan::new(vec![first.clone(), second], Some(10));
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2,mirror_plan=?3,published_size_bytes=NULL WHERE id=?1",
                    params![job.id, first, serde_json::to_string(&plan).unwrap()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let app = test_app(&directory);
    tauri::async_runtime::block_on(run_queue(app.handle())).unwrap();
    let saved = list(&database).unwrap().remove(0);
    assert_eq!(saved.status, DownloadStatus::Failed);
    assert!(
        saved
            .error
            .unwrap()
            .starts_with("All download links failed")
    );
    assert_eq!(
        server.join().unwrap(),
        [vec!["/first"; 4], vec!["/second"; 4]].concat()
    );
    crate::database::close_test_database(&app.state::<DatabaseState>());
    drop(app);
    drop(database);
    remove_directory(directory);
}

#[test]
fn changing_bandwidth_does_not_charge_previous_bytes() {
    let mut window = BandwidthWindow::new(0, 0);
    assert!(window.delay(100 * 1024 * 1024, 1024 * 1024).is_zero());
    let before = window.started.elapsed();
    let delay = window.delay(101 * 1024 * 1024, 1024 * 1024);
    let after = window.started.elapsed();
    assert!(delay >= Duration::from_secs(1).saturating_sub(after));
    assert!(delay <= Duration::from_secs(1).saturating_sub(before));
    assert!(window.delay(101 * 1024 * 1024, 0).is_zero());
}

#[test]
fn content_range_requires_matching_start_and_total() {
    assert!(content_range_matches("bytes 5-9/10", 5, 10));
    assert!(!content_range_matches("bytes 4-9/10", 5, 10));
    assert!(!content_range_matches("bytes 5-10/10", 5, 10));
    assert!(!content_range_matches("bytes 5-9/11", 5, 10));
}

#[test]
fn published_size_tolerance_keeps_host_length_exact_and_source_size_immutable() {
    for (actual, accepted) in [(97usize, true), (103, true), (96, false), (104, false)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/archive", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let mut payload=format!("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {actual}\r\nConnection: close\r\n\r\n").into_bytes();
            payload.extend(vec![42; actual]);
            socket.write_all(&payload).unwrap();
        });
        let (database, directory) = database_with_source();
        let database = std::sync::Arc::new(database);
        let job =
            queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
        database.with_connection(|connection| {
            connection.execute("UPDATE downloads SET mirror_plan=NULL,url=?2,size_bytes=100,published_size_bytes=100 WHERE id=?1",params![job.id,url]).map_err(database_error)?;
            Ok(())
        }).unwrap();
        let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
        let claimed = claim(&database).unwrap().unwrap();
        let result = tauri::async_runtime::block_on(transfer_job(
            &queue,
            database.clone(),
            &claimed,
            &HttpLinks(&queue.client),
            online,
        ));
        assert_eq!(result.is_ok(), accepted, "size {actual}: {result:?}");
        if accepted {
            assert_eq!(
                fs::metadata(queue.path(&job.id, "archive").unwrap())
                    .unwrap()
                    .len(),
                actual as u64
            );
            let sizes: (i64, i64) = database
                .with_connection(|connection| {
                    connection
                        .query_row(
                            "SELECT size_bytes,published_size_bytes FROM downloads WHERE id=?1",
                            [&job.id],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .map_err(database_error)
                })
                .unwrap();
            assert_eq!(sizes, (actual as i64, 100));
        }
        server.join().unwrap();
        drop(database);
        fs::remove_dir_all(directory).unwrap();
    }
}

#[test]
fn resumes_with_range_and_keeps_existing_bytes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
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
        stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-9/10\r\nETag: \"abc\"\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfghij").unwrap();
        String::from_utf8(request).unwrap()
    });
    let (database, directory) = database_with_source();
    let database = std::sync::Arc::new(database);
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = NULL, url = ?2, etag = '\"abc\"' WHERE id = ?1",
                    params![job.id, url],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(queue.path(&job.id, "part").unwrap(), b"abcde").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    assert_eq!(
        fs::read(queue.path(&job.id, "archive").unwrap()).unwrap(),
        b"abcdefghij"
    );
    let request = server.join().unwrap();
    assert!(request.to_ascii_lowercase().contains("range: bytes=5-\r\n"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("if-range: \"abc\"\r\n")
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn resumes_without_a_server_entity_tag() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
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
        stream.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-9/10\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfghij").unwrap();
        String::from_utf8(request).unwrap()
    });
    let (database, directory) = database_with_source();
    let database = std::sync::Arc::new(database);
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = NULL, url = ?2 WHERE id = ?1",
                    params![job.id, url],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(queue.path(&job.id, "part").unwrap(), b"abcde").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    assert_eq!(
        fs::read(queue.path(&job.id, "archive").unwrap()).unwrap(),
        b"abcdefghij"
    );
    let request = server.join().unwrap().to_ascii_lowercase();
    assert!(request.contains("range: bytes=5-\r\n"));
    assert!(!request.contains("if-range:"));
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn restarts_when_the_entity_tag_changed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        for response in [
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-9/10\r\nETag: \"changed\"\r\nContent-Length: 5\r\nConnection: close\r\n\r\nfghij".as_slice(),
            b"HTTP/1.1 200 OK\r\nETag: \"changed\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789".as_slice(),
        ] {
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
            stream.write_all(response).unwrap();
            requests.push(String::from_utf8(request).unwrap());
        }
        requests
    });
    let (database, directory) = database_with_source();
    let database = std::sync::Arc::new(database);
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = NULL, url = ?2, etag = '\"abc\"' WHERE id = ?1",
                    params![job.id, url],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(queue.path(&job.id, "part").unwrap(), b"abcde").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    assert_eq!(
        fs::read(queue.path(&job.id, "archive").unwrap()).unwrap(),
        b"0123456789"
    );
    let requests = server.join().unwrap();
    assert!(!requests[1].to_ascii_lowercase().contains("range:"));
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn restarts_when_server_ignores_range() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        for _ in 0..2 {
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
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789",
                )
                .unwrap();
            requests.push(String::from_utf8(request).unwrap());
        }
        requests
    });
    let (database, directory) = database_with_source();
    let database = std::sync::Arc::new(database);
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET mirror_plan = NULL, url = ?2, etag = '\"abc\"' WHERE id = ?1",
                    params![job.id, url],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(queue.path(&job.id, "part").unwrap(), b"abcde").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    assert_eq!(
        fs::read(queue.path(&job.id, "archive").unwrap()).unwrap(),
        b"0123456789"
    );
    let requests = server.join().unwrap();
    assert!(
        requests[0]
            .to_ascii_lowercase()
            .contains("range: bytes=5-\r\n")
    );
    assert!(!requests[1].to_ascii_lowercase().contains("range:"));
    let etag: Option<String> = database
        .with_connection(|connection| {
            connection
                .query_row(
                    "SELECT etag FROM downloads WHERE id = ?1",
                    [&job.id],
                    |row| row.get(0),
                )
                .map_err(database_error)
        })
        .unwrap();
    assert_eq!(etag, None);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

/// A local host for the parts of one folder link. It answers range requests and
/// cuts the first full answer for each path in `faults` after that many bytes.
struct PartHost {
    base: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    stop: std::sync::Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl PartHost {
    fn start(files: Vec<(String, Vec<u8>)>, faults: Vec<(String, usize)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (log, halt) = (requests.clone(), stop.clone());
        let thread = thread::spawn(move || {
            let mut faults = faults;
            while !halt.load(Ordering::Acquire) {
                let Ok((mut socket, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    if socket.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap().to_lowercase();
                let path = request.split(' ').nth(1).unwrap_or("").to_owned();
                let name = path.trim_start_matches("/p/").to_owned();
                let start = request
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|value| value.split('-').next())
                    .and_then(|value| value.parse::<usize>().ok());
                let probe = request.contains("range: bytes=0-7");
                log.lock().unwrap().push(match (probe, start) {
                    (true, _) => format!("probe {name}"),
                    (false, Some(start)) => format!("get {name} from {start}"),
                    (false, None) => format!("get {name}"),
                });
                let Some((_, body)) = files.iter().find(|(file, _)| file.to_lowercase() == name)
                else {
                    let _ = socket.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                };
                let total = body.len();
                let (status, first, last) = match (probe, start) {
                    (true, _) => ("206 Partial Content", 0, total.min(8)),
                    (false, Some(start)) => ("206 Partial Content", start, total),
                    (false, None) => ("200 OK", 0, total),
                };
                let range = if status.starts_with("206") {
                    format!("Content-Range: bytes {first}-{}/{total}\r\n", last - 1)
                } else {
                    String::new()
                };
                let _ = socket.write_all(format!("HTTP/1.1 {status}\r\n{range}Content-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", last - first).as_bytes());
                let mut end = last;
                if !probe
                    && start.is_none()
                    && let Some(position) = faults
                        .iter()
                        .position(|(file, _)| file.to_lowercase() == name)
                {
                    end = first + faults.remove(position).1;
                }
                let _ = socket.write_all(&body[first..end]);
            }
        });
        Self {
            base,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn url(&self, name: &str) -> String {
        format!("{}/p/{name}", self.base)
    }

    fn finish(mut self) -> Vec<String> {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        self.requests.lock().unwrap().clone()
    }
}

fn rar5_parts() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "Game.part1.rar".into(),
            include_bytes!("../../../test-fixtures/archive/rar5-vols.part1.rar").to_vec(),
        ),
        (
            "Game.part2.rar".into(),
            include_bytes!("../../../test-fixtures/archive/rar5-vols.part2.rar").to_vec(),
        ),
        (
            "Game.part3.rar".into(),
            include_bytes!("../../../test-fixtures/archive/rar5-vols.part3.rar").to_vec(),
        ),
    ]
}

type MultipartFixture = (
    std::sync::Arc<Database>,
    DownloadQueueState,
    DownloadJob,
    PathBuf,
    FolderLinks,
);

/// Resolves one folder link to the parts a [`PartHost`] serves.
struct FolderLinks {
    uri: String,
    /// (name, URL) of each part.
    files: Vec<(String, String)>,
}

impl LinkResolver for FolderLinks {
    async fn resolve(
        &self,
        uri: &str,
        _plain_http: PlainHttp,
    ) -> Result<ResolvedDownload, ResolveError> {
        if uri != self.uri {
            return Err(ResolveError::Link(format!("Unknown test link {uri}")));
        }
        Ok(ResolvedDownload {
            files: self
                .files
                .iter()
                .map(|(name, url)| ResolvedFile {
                    url: url.clone(),
                    name: Some(name.clone()),
                    headers: HeaderMap::new(),
                })
                .collect(),
        })
    }
}

/// A queued job whose only link is a folder holding `parts` on `host`, listed in
/// reverse so the order has to come from the names.
fn multipart_job(host: &PartHost, parts: &[(String, Vec<u8>)]) -> MultipartFixture {
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let folder = format!("{}/folder", host.base);
    let total: usize = parts.iter().map(|(_, bytes)| bytes.len()).sum();
    let joined: Vec<u8> = parts.iter().flat_map(|(_, bytes)| bytes.clone()).collect();
    let hash = crate::sha256::hex_digest(&joined);
    let plan = MirrorPlan::new(vec![folder.clone()], None);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2, size_bytes=?3, sha256=?4, mirror_plan=?5, published_size_bytes=NULL WHERE id=?1",
                    params![job.id, folder, total as i64, hash, plan.save().unwrap()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    let links = FolderLinks {
        uri: folder,
        files: parts
            .iter()
            .rev()
            .map(|(name, _)| (name.clone(), host.url(name)))
            .collect(),
    };
    (std::sync::Arc::new(database), queue, job, directory, links)
}

#[test]
fn multipart_job_downloads_every_part_and_extracts_them_together() {
    let parts = rar5_parts();
    let host = PartHost::start(parts.clone(), Vec::new());
    let (database, queue, job, directory, links) = multipart_job(&host, &parts);
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &links,
        online,
    ))
    .unwrap();
    assert_eq!(
        host.finish(),
        vec![
            "probe game.part1.rar",
            "probe game.part2.rar",
            "probe game.part3.rar",
            "get game.part1.rar",
            "get game.part2.rar",
            "get game.part3.rar",
        ]
    );
    for (index, (_, bytes)) in parts.iter().enumerate() {
        assert_eq!(
            &fs::read(queue.job_files(&job.id).unwrap().part_path(index, true)).unwrap(),
            bytes
        );
    }
    let saved = list(&database).unwrap().remove(0);
    assert_eq!(saved.downloaded_bytes, saved.size_bytes);
    assert_eq!(
        saved.parts,
        Some(PartProgress {
            current: 3,
            total: 3
        })
    );
    finish(&database, &job.id, DownloadStatus::Downloaded, None).unwrap();
    let stage = stage_one(&queue, &database, &job.id).unwrap();
    assert_eq!(
        fs::read(stage.join("vols/smallfile.txt")).unwrap().len(),
        2050
    );
    assert_eq!(
        fs::read(stage.join("vols/bigfile.txt")).unwrap().len(),
        205_000
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_failed_part_is_retried_without_downloading_finished_parts_again() {
    let parts = rar5_parts();
    let host = PartHost::start(parts.clone(), vec![("Game.part2.rar".into(), 1000)]);
    let (database, queue, job, directory, links) = multipart_job(&host, &parts);
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &links,
        online,
    ))
    .unwrap();
    let requests = host.finish();
    assert_eq!(
        requests
            .iter()
            .filter(|request| *request == "get game.part1.rar")
            .count(),
        1
    );
    assert!(
        requests.contains(&"get game.part2.rar from 1000".to_owned()),
        "{requests:?}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.starts_with("probe"))
            .count(),
        3
    );
    for (index, (_, bytes)) in parts.iter().enumerate() {
        assert_eq!(
            &fs::read(queue.job_files(&job.id).unwrap().part_path(index, true)).unwrap(),
            bytes
        );
    }
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn restart_continues_from_the_first_incomplete_part() {
    let parts = rar5_parts();
    let host = PartHost::start(parts.clone(), Vec::new());
    let (database, queue, job, directory, links) = multipart_job(&host, &parts);
    let folder = links.uri.clone();
    let mut plan = MirrorPlan::new(vec![folder.clone()], None);
    plan.parts = Some(PartLayout {
        uri: folder,
        scheme: PartScheme::RarVolumes,
        parts: parts
            .iter()
            .map(|(name, bytes)| crate::download_selection::StoredPart {
                name: name.clone(),
                size: bytes.len() as u64,
            })
            .collect(),
    });
    // The previous run finished part 1 and wrote 500 bytes of part 2 before it stopped.
    let done = parts[0].1.len() + 500;
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET status='downloading', mirror_plan=?2, downloaded_bytes=?3 WHERE id=?1",
                    params![job.id, plan.save().unwrap(), done as i64],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    fs::write(
        queue.job_files(&job.id).unwrap().part_path(0, true),
        &parts[0].1,
    )
    .unwrap();
    fs::write(
        queue.job_files(&job.id).unwrap().part_path(1, false),
        &parts[1].1[..500],
    )
    .unwrap();
    assert_eq!(
        list(&database).unwrap()[0].parts,
        Some(PartProgress {
            current: 2,
            total: 3
        })
    );
    recover(&database).unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &links,
        online,
    ))
    .unwrap();
    assert_eq!(
        host.finish(),
        vec!["get game.part2.rar from 500", "get game.part3.rar"]
    );
    assert_eq!(
        &fs::read(queue.job_files(&job.id).unwrap().part_path(1, true)).unwrap(),
        &parts[1].1
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn an_incomplete_set_fails_with_the_missing_part() {
    let mut parts = rar5_parts();
    parts.remove(1);
    let host = PartHost::start(parts.clone(), Vec::new());
    let (database, queue, _, directory, links) = multipart_job(&host, &parts);
    let claimed_job = claim(&database).unwrap().unwrap();
    let error = tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &links,
        online,
    ))
    .unwrap_err();
    assert!(
        error.to_string().contains("Game.part2.rar is missing"),
        "{error}"
    );
    assert!(host.finish().is_empty());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn cancelling_removes_every_part_file() {
    let (database, queue, job, directory) = downloaded_fixture();
    let files = [
        queue.job_files(&job.id).unwrap().part_path(0, true),
        queue.job_files(&job.id).unwrap().part_path(1, true),
        queue.job_files(&job.id).unwrap().part_path(2, false),
    ];
    for file in &files {
        fs::write(file, b"part").unwrap();
    }
    let unrelated = queue
        .job_files(&Uuid::new_v4().to_string())
        .unwrap()
        .part_path(0, true);
    fs::write(&unrelated, b"other").unwrap();
    let stage = queue.path(&job.id, "stage").unwrap();
    fs::create_dir_all(&stage).unwrap();
    set_status(&database, &job.id, DownloadStatus::Cancelled);
    clean_cancelled(&queue, &database).unwrap();
    assert!(files.iter().all(|file| !file.exists()));
    assert!(!queue.path(&job.id, "archive").unwrap().exists());
    assert!(!stage.exists());
    assert!(unrelated.exists());
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_plan_saved_by_the_previous_version_still_downloads() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nPK\x03\x04abcdef",
            )
            .unwrap();
    });
    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    // The previous format: no `format` field and no parts.
    let stored = format!(r#"{{"uris":["{url}"],"index":0,"failures":1,"expected_size":null}}"#);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2, mirror_plan=?3, published_size_bytes=NULL WHERE id=?1",
                    params![job.id, url, stored],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let database = std::sync::Arc::new(database);
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    assert_eq!(list(&database).unwrap()[0].parts, None);
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    server.join().unwrap();
    assert_eq!(
        fs::read(queue.path(&job.id, "archive").unwrap()).unwrap(),
        b"PK\x03\x04abcdef"
    );
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn mirror_switch_advances_attempt_id_and_emits_zero_reset_delta() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let first = format!("http://{}/first", listener.local_addr().unwrap());
    let second = format!("http://{}/second", listener.local_addr().unwrap());
    let payload = b"PK\x03\x04second-archive";
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        for index in 0..6 {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("Mirror request {index} was not received: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            if index < 4 {
                let text = String::from_utf8(request).unwrap().to_lowercase();
                let offset = text
                    .split("range: bytes=")
                    .nth(1)
                    .and_then(|value| value.split('-').next())
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or(0);
                let remaining = 10 - offset;
                let range = if offset > 0 {
                    format!("Content-Range: bytes {offset}-9/10\r\n")
                } else {
                    String::new()
                };
                let status = if offset > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\n{range}ETag: \"first\"\r\nContent-Length: {remaining}\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                socket
                    .write_all(&b"bad"[..remaining.saturating_sub(1).min(3)])
                    .unwrap();
            } else {
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                socket.write_all(payload).unwrap();
            }
        }
    });

    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    let plan =
        crate::download_selection::MirrorPlan::new(vec![first.clone(), second.clone()], None);
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2,mirror_plan=?3,published_size_bytes=NULL WHERE id=?1",
                    params![job.id, first, serde_json::to_string(&plan).unwrap()],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let database = std::sync::Arc::new(database);
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    let mut progress_rx = queue.subscribe_progress();
    let claimed_job = claim(&database).unwrap().unwrap();

    let observed = tauri::async_runtime::block_on(async {
        let deltas = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let collector = deltas.clone();
        let watcher = tokio::spawn(async move {
            while progress_rx.changed().await.is_ok() {
                if let Some(delta) = progress_rx.borrow_and_update().clone() {
                    collector.lock().unwrap().push(delta);
                }
            }
        });
        transfer_job(
            &queue,
            database.clone(),
            &claimed_job,
            &HttpLinks(&queue.client),
            online,
        )
        .await
        .unwrap();
        watcher.abort();
        deltas.lock().unwrap().clone()
    });
    server.join().unwrap();

    let final_attempt = queue.attempt_id(&job.id).unwrap();
    assert!(
        final_attempt > 1,
        "mirror switch must strictly increment attempt_id"
    );
    let last_delta = queue.subscribe_progress().borrow().clone().unwrap();
    assert_eq!(last_delta.attempt_id, final_attempt);
    assert_eq!(last_delta.downloaded_bytes, payload.len() as u64);
    assert!(
        observed
            .iter()
            .any(|delta| delta.attempt_id == final_attempt && delta.downloaded_bytes == 0),
        "mirror switch must emit a byte-zero reset delta on the new attempt: {observed:?}"
    );

    let mut listed = list(&database).unwrap();
    queue.apply_attempt_ids(&mut listed).unwrap();
    assert_eq!(listed[0].attempt_id, final_attempt);

    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn resume_rejection_advances_attempt_id_when_restarting_from_zero() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/archive", listener.local_addr().unwrap());
    let payload = b"PK\x03\x04fresh-file";
    let server = thread::spawn(move || {
        for index in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            if index == 0 {
                // Reject range resume by returning 200 OK instead of 206 Partial Content.
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        )
                        .as_bytes(),
                    )
                    .unwrap();
            } else {
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                socket.write_all(payload).unwrap();
            }
        }
    });

    let (database, directory) = database_with_source();
    let job = queue_release(&database, "https://example.invalid/portal.zip", "1", false).unwrap();
    database
        .with_connection(|connection| {
            connection
                .execute(
                    "UPDATE downloads SET url=?2, size_bytes=?3, published_size_bytes=?3, downloaded_bytes=5, etag='\"old\"', mirror_plan=NULL WHERE id=?1",
                    params![job.id, url, payload.len() as i64],
                )
                .map_err(database_error)?;
            Ok(())
        })
        .unwrap();
    let database = std::sync::Arc::new(database);
    let queue = DownloadQueueState::new(Ok(directory.clone()), "test").unwrap();
    fs::write(queue.path(&job.id, "part").unwrap(), b"stale").unwrap();
    let claimed_job = claim(&database).unwrap().unwrap();
    tauri::async_runtime::block_on(transfer_job(
        &queue,
        database.clone(),
        &claimed_job,
        &HttpLinks(&queue.client),
        online,
    ))
    .unwrap();
    server.join().unwrap();

    // Claim started attempt 1; resume rejection forced restart from zero on attempt 2.
    assert_eq!(queue.attempt_id(&job.id).unwrap(), 2);
    let last_delta = queue.subscribe_progress().borrow().clone().unwrap();
    assert_eq!(last_delta.attempt_id, 2);
    assert_eq!(last_delta.downloaded_bytes, payload.len() as u64);

    drop(database);
    fs::remove_dir_all(directory).unwrap();
}
