//! Blocking HTTPS for JNI and the iOS C ABI. Calls originate on an application
//! worker. The caller explicitly selects the account scope, never a fallback.
//! The shared network layer enforces TLS, trusted roots and per-scope routes.

pub(super) const CAPACITY: usize = 2 + peerdesk_net::MAX_ACCOUNT_RESPONSE_BYTES;

// Both apps decode the two-byte, big-endian HTTP status before touching the
// response body. A transport error has no status and is never replayed here.
pub(super) fn request(
    custom: bool,
    method: &str,
    url: &str,
    bearer: &str,
    json: &str,
) -> Option<Vec<u8>> {
    let token = (!bearer.is_empty()).then_some(bearer);
    let body = (!json.is_empty()).then_some(json.as_bytes());
    let (status, bytes) = if custom {
        peerdesk_net::https::custom_account_request(method, url, token, body)
    } else {
        peerdesk_net::https::account_request(method, url, token, body)
    }?;
    encode(status, &bytes)
}

fn encode(status: u16, bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() > CAPACITY - 2 {
        return None;
    }
    let mut out = Vec::with_capacity(2 + bytes.len());
    out.extend_from_slice(&status.to_be_bytes());
    out.extend_from_slice(bytes);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_https_framing_preserves_status_bytes_and_size_limit() {
        assert_eq!(encode(401, b""), Some(vec![1, 145]));
        assert_eq!(encode(404, b"{}"), Some(vec![1, 148, b'{', b'}']));
        let body = "工作室😀".as_bytes();
        assert_eq!(
            encode(200, body).as_deref().and_then(|v| v.get(2..)),
            Some(body)
        );
        assert_eq!(
            encode(200, &vec![0; CAPACITY - 2]).map(|v| v.len()),
            Some(CAPACITY)
        );
        assert!(encode(200, &vec![0; CAPACITY - 1]).is_none());
    }
}
