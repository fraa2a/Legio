pub(crate) fn encode(metadata: Vec<u8>, bytes: &[u8]) -> Result<tauri::ipc::Response, String> {
    if metadata.len() > 4096 {
        return Err("Artwork metadata exceeds the size limit".to_owned());
    }
    crate::application_log::artwork_checkpoint(
        "artwork_ipc",
        format!(
            "stage=payload_start; image_bytes={}; metadata_bytes={}",
            bytes.len(),
            metadata.len()
        ),
    );
    let mut payload = Vec::with_capacity(4 + metadata.len() + bytes.len());
    payload.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
    payload.extend_from_slice(&metadata);
    payload.extend_from_slice(bytes);
    crate::application_log::artwork_checkpoint(
        "artwork_ipc",
        format!("stage=payload_ready; bytes={}", payload.len()),
    );
    Ok(tauri::ipc::Response::new(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::ipc::{InvokeResponseBody, IpcResponse};

    #[test]
    fn encodes_borrowed_slice() {
        let bytes = [0, 0x80, 0xff, 0];
        let response = encode(b"{}".to_vec(), &bytes[1..3]).unwrap();
        let InvokeResponseBody::Raw(payload) = response.body().unwrap() else {
            panic!("Expected a raw artwork response");
        };
        assert_eq!(payload, b"\x02\0\0\0{}\x80\xff");
    }

    #[test]
    fn enforces_metadata_limit() {
        assert!(encode(vec![0; 4096], &[]).is_ok());
        assert_eq!(
            encode(vec![0; 4097], &[]).err().as_deref(),
            Some("Artwork metadata exceeds the size limit")
        );
    }
}
