// Drives the helper socket, HTTP openers and stream notifications on the
// scratch app with a registered helper, then replaces and revokes its token.
use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

#[tokio::test]
async fn helper_relay_replies_replacement_and_revocation() {
    tokio::time::timeout(std::time::Duration::from_secs(12), async {
        let s = serve(CallersMode::Enforce, &[]).await;
        let book = &s.keeper.gate.book;
        let helper = book.mint(CallerKind::Helper, MintOpts::label("desktop"));
        let url = format!(
            "ws://{}/api/helper?name=mac&platform=darwin&openers=code",
            s.addr
        );
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("x-canopy-token", helper.token.parse().unwrap());
        let mut events = s.state.events.subscribe();
        let (mut socket, _) = connect_async(request.clone()).await.unwrap();
        let listed: Value = serde_json::from_str(&events.recv().await.unwrap()).unwrap();
        assert_eq!(listed["type"], "helpers");
        assert_eq!(listed["helpers"][0]["local"], true);
        let page = book.mint(CallerKind::Page, MintOpts::label("page"));
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::new();
        let open = || {
            let req = client
                .post(format!("http://{}/api/repos/openfile?id=a%2Frepo", s.addr))
                .header("x-canopy-token", &page.token)
                .body(r#"{"helper":"mac","file":"src/a.rs","line":7,"column":11}"#);
            tokio::spawn(async move { req.send().await.unwrap() })
        };
        let reply = open();
        let frame: Value =
            serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(frame["file"]["file"], "src/a.rs");
        assert_eq!(frame["file"]["line"], 7);
        assert_eq!(frame["file"]["column"], 11);
        socket
            .send(Message::text(
                json!({"id":frame["id"],"ok":true}).to_string(),
            ))
            .await
            .unwrap();
        assert_eq!(reply.await.unwrap().status(), 200);
        let pending = open();
        assert!(socket.next().await.unwrap().unwrap().is_text());
        let (mut replacement, _) = connect_async(request).await.unwrap();
        assert_eq!(pending.await.unwrap().status(), 502);
        let Message::Close(Some(closed)) = socket.next().await.unwrap().unwrap() else {
            panic!("expected replaced connection to close")
        };
        assert!(closed.reason.contains("another helper"));
        book.revoke(&helper.caller.id).unwrap();
        let Message::Close(Some(closed)) = replacement.next().await.unwrap().unwrap() else {
            panic!("expected revoked connection to close")
        };
        assert_eq!(u16::from(closed.code), 1008);
        let list = client
            .get(format!("http://{}/api/helpers", s.addr))
            .header("x-canopy-token", &page.token)
            .send()
            .await
            .unwrap();
        assert_eq!(list.text().await.unwrap(), "[]");
    })
    .await
    .unwrap();
}
