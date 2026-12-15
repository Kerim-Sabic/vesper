#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
mod files;
mod gpu;
mod media;
mod phone;
mod server;
mod session;

use std::{env, io, net::SocketAddr};
use tokio::{
    net::TcpListener,
    sync::watch,
    time::{Duration, timeout},
};

async fn last_window_closed(mut count: watch::Receiver<usize>) {
    let mut grace = Duration::from_secs(60);
    loop {
        let empty = *count.borrow_and_update() == 0;
        if empty {
            if !matches!(timeout(grace, count.changed()).await, Ok(Ok(()))) {
                return;
            }
        } else {
            grace = Duration::from_secs(4);
            if count.changed().await.is_err() {
                return;
            }
        }
    }
}

fn open_window(url: &str) -> io::Result<()> {
    use std::process::Command;
    #[cfg(target_os = "windows")]
    {
        for base in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(dir) = env::var_os(base) {
                let edge =
                    std::path::PathBuf::from(dir).join("Microsoft/Edge/Application/msedge.exe");
                if edge.is_file()
                    && Command::new(edge)
                        .arg(format!("--app={url}"))
                        .spawn()
                        .is_ok()
                {
                    return Ok(());
                }
            }
        }
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()?;
    }
    #[cfg(not(target_os = "windows"))]
    Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    })
    .arg(url)
    .spawn()?;
    Ok(())
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let port = env::var("VESPER_PORT")
        .unwrap_or_else(|_| "39719".into())
        .parse::<u16>()
        .ok()
        .filter(|x| *x != 0)
        .ok_or_else(|| io::Error::other("Invalid VESPER_PORT"))?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let args: Vec<String> = env::args().skip(1).collect();
    let open = !args.iter().any(|a| a == "--serve");
    if args.iter().any(|a| a != "--serve") {
        println!("Usage: vesper [--serve]");
        return Ok(());
    }

    let listener = match TcpListener::bind(addr).await {
        Ok(socket) => socket,
        Err(err) if open && err.kind() == io::ErrorKind::AddrInUse => {
            TcpListener::bind("127.0.0.1:0").await?
        }
        Err(err) => return Err(err),
    };
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/");
    println!("Vesper is running at {url}");
    #[cfg(windows)]
    if open {
        desktop::start();
    }
    if open && let Err(err) = open_window(&url) {
        #[cfg(windows)]
        desktop::close();
        return Err(err);
    }
    let (windows, count) = watch::channel(0usize);
    let result = axum::serve(listener, server::router(addr, windows))
        .with_graceful_shutdown(async move {
            tokio::select! {
                _=tokio::signal::ctrl_c(), if !open=>{},
                _=last_window_closed(count), if open=>{},
            }
        })
        .await;
    #[cfg(windows)]
    if open {
        desktop::close();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn app_survives_reload_then_exits_after_last_window() {
        let (tx, rx) = watch::channel(1);
        let mut watcher = tokio::spawn(last_window_closed(rx));
        tokio::task::yield_now().await;
        tx.send(0).unwrap();
        assert!(
            timeout(Duration::from_millis(150), &mut watcher)
                .await
                .is_err()
        );
        tx.send(1).unwrap();
        assert!(
            timeout(Duration::from_millis(150), &mut watcher)
                .await
                .is_err()
        );
        tx.send(0).unwrap();
        timeout(Duration::from_secs(6), watcher)
            .await
            .unwrap()
            .unwrap();
    }
}
