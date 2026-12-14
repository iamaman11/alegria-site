use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use Service::{Analytics, SearchConsole};

const GRANT: &str = r#"{"access_token":"fake-token","expires_in":3600,"token_type":"Bearer"}"#;
const TOKEN: &str = "POST /token ";
const GSC: &str = "GET /webmasters/v3/sites/sc-domain:example.org ";
const GA4: &str = "GET /v1beta/properties/123/metadata ";

fn fixture(
    requests: Vec<(&'static str, u16, &'static str)>,
) -> (GoogleConnection, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut connection = GoogleConnection::load(|name| Some(format!("fake+{name}")));
    connection.endpoint = Some(format!("http://{}/token", listener.local_addr().unwrap()));
    let server = std::thread::spawn(move || {
        for (request, status, body) in requests {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with(request), "{line}");
            let mut len = 0;
            let mut bearer = false;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let header = line.to_ascii_lowercase();
                if let Some(size) = header.strip_prefix("content-length: ") {
                    len = size.trim().parse().unwrap();
                }
                bearer |= header.trim() == "authorization: bearer fake-token";
            }
            if request == TOKEN {
                assert!(!bearer);
                let mut form = vec![0; len];
                reader.read_exact(&mut form).unwrap();
                assert_eq!(String::from_utf8(form).unwrap(), "grant_type=refresh_token&client_id=fake%2BGOOGLE_CLIENT_ID&client_secret=fake%2BGOOGLE_CLIENT_SECRET&refresh_token=fake%2BGOOGLE_REFRESH_TOKEN");
            } else {
                assert!(bearer);
            }
            write!(
                socket,
                "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (connection, server)
}

#[tokio::test]
async fn concurrent_reads_share_refresh_then_expiry_renews_once() {
    let (connection, server) = fixture(vec![(TOKEN, 200, GRANT); 2]);
    let (one, two) = tokio::join!(connection.token(SearchConsole), connection.token(Analytics));
    let old = one.unwrap();
    assert!(Arc::ptr_eq(&old.0, &two.unwrap().0));
    connection.cached.lock().await.as_mut().unwrap().refresh_at = Instant::now();
    let current = connection.token(Analytics).await.unwrap();
    assert!(!Arc::ptr_eq(&old.0, &current.0));
    connection.invalidate(&old).await;
    assert!(Arc::ptr_eq(
        &connection.token(SearchConsole).await.unwrap().0,
        &current.0
    ));
    server.join().unwrap();
}

#[tokio::test]
async fn unauthorized_invalidates_without_resending_and_forbidden_keeps_token() {
    let (c, server) = fixture(vec![
        (TOKEN, 200, GRANT),
        (GSC, 401, "secret error"),
        (TOKEN, 200, GRANT),
        (GA4, 403, "secret error"),
        (GSC, 200, r#"{"permissionLevel":"siteOwner"}"#),
        (GA4, 200, r#"{"name":"properties/123/metadata"}"#),
    ]);
    let gsc = || c.check(SearchConsole, "sc-domain:example.org", true);
    let ga4 = || c.check(Analytics, "123", true);
    assert_eq!(gsc().await.code, Some("google.token_rejected"));
    assert_eq!(ga4().await.code, Some("google.permission_denied"));
    assert_eq!(gsc().await.status, "ok");
    assert_eq!(ga4().await.status, "ok");
    server.join().unwrap();
}

#[tokio::test]
async fn invalid_grant_does_not_fall_back_or_disclose_provider_content() {
    let (c, server) = fixture(vec![(
        TOKEN,
        400,
        r#"{"error":"invalid_grant","error_description":"private"}"#,
    )]);
    let check = c.check(Analytics, "123", true).await;
    assert_eq!(check.code, Some("google.oauth_invalid_grant"));
    assert!(check.next_step.is_some());
    let json = serde_json::to_string(&check).unwrap();
    assert!(!json.contains("private") && !json.contains("fake"));
    server.join().unwrap();
}

#[tokio::test]
async fn explicit_scope_is_checked_independently_for_each_api() {
    let (c, server) = fixture(vec![(
        TOKEN,
        200,
        r#"{"access_token":"fake","token_type":"Bearer","expires_in":3600,"scope":"https://www.googleapis.com/auth/analytics.readonly"}"#,
    )]);
    assert_eq!(
        c.token(SearchConsole).await.err(),
        Some(AccessError::MissingScope)
    );
    assert!(c.token(Analytics).await.is_ok());
    server.join().unwrap();
}

#[tokio::test]
async fn local_checks_are_offline_and_partial_config_fails_closed() {
    let c = GoogleConnection::load(|key| (key == "GSC_ACCESS_TOKEN").then(|| "legacy".into()));
    assert_eq!(c.token(SearchConsole).await.unwrap().bearer(), "legacy");
    assert_eq!(c.token(Analytics).await.err(), Some(AccessError::Missing));
    assert_eq!(
        c.check(SearchConsole, "https://example.org/", false)
            .await
            .status,
        "configured"
    );
    let incomplete =
        GoogleConnection::load(|key| (key != "GOOGLE_CLIENT_ID").then(|| "legacy".into()));
    assert_eq!(
        incomplete.token(Analytics).await.err(),
        Some(AccessError::IncompleteOAuth)
    );
    let oauth = GoogleConnection::load(|_| Some("unused".into()));
    assert_eq!(
        oauth.check(Analytics, "123", false).await.status,
        "configured"
    );
    assert_eq!(
        oauth.check(Analytics, "0", true).await.code,
        Some("google.invalid_property")
    );
}

#[test]
fn rejects_bad_credentials_expiry_and_property_evidence() {
    use response_json::{decode, verify};
    let now = Instant::now();
    for body in [
        r#"{"access_token":"a b","token_type":"Bearer","expires_in":3600}"#,
        r#"{"access_token":"a","token_type":"other","expires_in":3600}"#,
        r#"{"access_token":"a","token_type":"Bearer","expires_in":0}"#,
    ] {
        assert_eq!(
            decode(200, body.as_bytes(), now).err(),
            Some(AccessError::InvalidResponse)
        );
    }
    assert_eq!(
        decode(401, br#"{"error":"invalid_client"}"#, now).err(),
        Some(AccessError::InvalidClient)
    );
    assert_eq!(
        decode(200, GRANT.as_bytes(), now).unwrap().refresh_at,
        now + Duration::from_secs(3540)
    );
    assert_eq!(
        verify(Analytics, "123", br#"{"name":"properties/321/metadata"}"#),
        Err(AccessError::InvalidResponse)
    );
    assert_eq!(
        verify(
            SearchConsole,
            "",
            br#"{"permissionLevel":"siteUnverifiedUser"}"#
        ),
        Err(AccessError::Forbidden)
    );
}

#[tokio::test]
async fn invalid_properties_stop_before_a_refresh() {
    let c = GoogleConnection::load(|_| Some("unused".into()));
    for (service, target) in [
        (Analytics, "18446744073709551616"),
        (Analytics, "001"),
        (SearchConsole, "sc-domain:example.org/path"),
        (SearchConsole, "https://example.org/?private=1"),
    ] {
        let check = c.check(service, target, false).await;
        assert_eq!(check.code, Some("google.invalid_property"));
    }
}
