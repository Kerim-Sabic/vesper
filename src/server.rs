use crate::{
    files,
    session::{self, Mode},
};
use axum::{
    Router,
    extract::{Request, WebSocketUpgrade},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use std::net::SocketAddr;

fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    include!(concat!(env!("OUT_DIR"), "/web.rs"))
}
fn valid(headers: &HeaderMap, host: &str, socket: bool) -> bool {
    headers.get(header::HOST).is_some_and(|h| h == host)
        && (!socket
            || headers
                .get(header::ORIGIN)
                .is_some_and(|o| o == format!("http://{host}").as_str()))
}
pub fn router(addr: SocketAddr, windows: tokio::sync::watch::Sender<usize>) -> Router {
    let mode = match std::env::var("VESPER_TEST_MODE").as_deref() {
        Ok("loopback") => Mode::LocalTest,
        Ok("relay") => Mode::RelayTest,
        _ => Mode::Online,
    };
    let host = addr.to_string();
    let policy=HeaderValue::from_str(&format!("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; img-src 'self' blob:; connect-src 'self' ws://{host}; media-src 'self' blob:; form-action 'none'")).unwrap();
    Router::new()
        .route(
            "/window",
            get(move |ws: WebSocketUpgrade| async move {
                ws.max_message_size(128)
                    .on_upgrade(move |mut socket| async move {
                        windows.send_modify(|n| *n += 1);
                        #[cfg(windows)]
                        if let Some(mut actions)=crate::desktop::subscribe() {
                            use axum::extract::ws::Message;
                            let _=socket.send(Message::Text(crate::desktop::status().into())).await;
                            loop{
                                tokio::select!{
                                    action=actions.recv()=>match action{
                                        Ok(s)=>if socket.send(Message::Text(s.into())).await.is_err(){break;},
                                        Err(_)=>break,
                                    },
                                    incoming=socket.recv()=>match incoming{
                                        Some(Ok(Message::Text(s)))=>crate::desktop::command(&s),
                                        Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break,
                                        _=>(),
                                    }
                                }
                            }
                            crate::desktop::command("unload");
                        } else {while let Some(Ok(_))=socket.recv().await{}}
                        #[cfg(not(windows))]
                        while let Some(Ok(_))=socket.recv().await{}
                        windows.send_modify(|n| *n = n.saturating_sub(1));
                    })
            }),
        )
        .route(
            "/history-key",
            get(move |ws: WebSocketUpgrade| async move {
                ws.max_message_size(4096).on_upgrade(move |mut socket| async move {
                    use axum::extract::ws::Message;
                    use sha2::{Sha256,Digest};
                    // The contact secret never leaves Rust. Derive a separate
                    // storage key locally, even when the relay is unreachable.
                    if let Ok(Some(Ok(Message::Text(sealed))))=tokio::time::timeout(std::time::Duration::from_secs(5),socket.recv()).await
                        && let Ok(key)=crate::phone::unseal(&sealed) {
                        let data=Sha256::new().chain_update(b"vesper/local-history/v1\0").chain_update(key.to_bytes()).finalize();
                        let _=socket.send(Message::Binary(data.to_vec().into())).await;
                    }
                })
            }),
        )
        .route(
            "/phone",
            get(move |ws: WebSocketUpgrade| async move {
                ws.max_message_size(32768)
                    .on_upgrade(move |socket| crate::phone::serve(socket, mode, addr.port()))
            }),
        )
        .route(
            "/socket",
            get(move |ws: WebSocketUpgrade| async move {
                ws.max_message_size(files::LIMIT + 1024)
                    .max_frame_size(files::LIMIT + 1024)
                    .on_upgrade(move |socket| session::serve(socket, mode))
            }),
        )
        .fallback(get(|uri: Uri| async move {
            let path = if uri.path() == "/" {
                "/index.html"
            } else {
                uri.path()
            };
            match asset(path) {
                Some((mime, bytes)) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }))
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let allow = valid(
                req.headers(),
                &host,
                matches!(req.uri().path(), "/phone" | "/socket" | "/window" | "/history-key"),
            );
            let policy = policy.clone();
            async move {
                if !allow {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let mut response: Response = next.run(req).await;
                let headers = response.headers_mut();
                headers.insert(header::CONTENT_SECURITY_POLICY, policy);
                headers.insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
                headers.insert(
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("no-referrer"),
                );
                headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn websocket_only_for_embedded_origin() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:3478"));
        assert!(!valid(&h, "127.0.0.1:3478", true));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.org"),
        );
        assert!(!valid(&h, "127.0.0.1:3478", true));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:3478"),
        );
        assert!(valid(&h, "127.0.0.1:3478", true));
        assert!(!valid(&h, "localhost:3478", false));
    }
}
