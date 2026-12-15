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
    let policy=HeaderValue::from_str(&format!("default-src 'self'; script-src 'self'; style-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; img-src 'self' blob:; connect-src 'self' ws://{host}; media-src 'self' blob:; form-action 'none'")).unwrap();
    Router::new()
        .route(
            "/window",
            get(move |ws: WebSocketUpgrade| async move {
                ws.max_message_size(128)
                    .on_upgrade(move |mut socket| async move {
                        windows.send_modify(|n| *n += 1);
                        while let Some(Ok(message)) = socket.recv().await {
                            if matches!(message, axum::extract::ws::Message::Close(_)) {
                                break;
                            }
                        }
                        windows.send_modify(|n| *n = n.saturating_sub(1));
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
                matches!(req.uri().path(), "/phone" | "/socket" | "/window"),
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
