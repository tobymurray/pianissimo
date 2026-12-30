mod http;
mod instrument;
mod practice;
mod recordings;
mod state;

use std::{
    env, fs, io,
    net::SocketAddrV4,
    os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::{
    net::{TcpListener, UnixListener},
    time::interval,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?);
    let state_dir = home.join(".local/state/pianissimo");
    let path = |key, default: PathBuf| env::var_os(key).map_or(default, PathBuf::from);
    let daemon = path("PIANISSIMO_SOCKET", state_dir.join("metronome.sock"));
    let web_socket = path("PIANISSIMO_WEB_SOCKET", state_dir.join("web.sock"));
    let lesson = path("PIANISSIMO_LESSON_FILE", state_dir.join("lesson.json"));
    let recordings = path("PIANISSIMO_REC_DIR", home.join("recordings"));
    let assets = path(
        "PIANISSIMO_WEB_ASSETS",
        home.join(".local/share/pianissimo/web"),
    );
    let bind: SocketAddrV4 = env::var("PIANISSIMO_WEB_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8765".into())
        .parse()?;
    let prefix: u8 = env::var("PIANISSIMO_WEB_PREFIX")
        .unwrap_or_else(|_| "24".into())
        .parse()?;
    if !(bind.ip().is_private() || bind.ip().is_loopback()) || !(8..=32).contains(&prefix) {
        return Err(
            "Bind to a private IPv4 or loopback address with a LAN prefix length of 8–32.".into(),
        );
    }
    if !assets.join("index.html").is_file() {
        return Err(format!("No built frontend at {}", assets.display()).into());
    }

    let app = state::App::open(daemon, recordings, lesson)?;
    let access = http::Access {
        bind: *bind.ip(),
        prefix,
        hostname: env::var("PIANISSIMO_WEB_HOSTNAME").ok(),
    };
    let router = http::router(app.clone(), &assets, access);
    let tcp = TcpListener::bind(bind).await?;
    let (local, _socket_guard) = bind_local(&web_socket)?;
    eprintln!("pianissimo-web listening at http://{}/", tcp.local_addr()?);
    tokio::spawn(async move {
        let mut ticks = interval(Duration::from_millis(300));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut missed = 0_u8;
        loop {
            ticks.tick().await;
            if let Ok(_guard) = app.instrument_lock.try_lock() {
                match instrument::observe(&app.daemon).await {
                    Ok(next) => {
                        missed = 0;
                        app.model().observe_recorder(next);
                        instrument::apply_exercise_tempo(&app).await;
                    }
                    Err(error) => {
                        missed = missed.saturating_add(1);
                        if missed >= 2
                            || matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                            )
                        {
                            app.model()
                                .observe_recorder(pianissimo_domain::Recorder::default());
                        }
                    }
                }
            }
        }
    });
    tokio::select! {
        result = axum::serve(tcp, router.clone().into_make_service_with_connect_info::<std::net::SocketAddr>()) => result?,
        result = axum::serve(local, router) => result?,
        _ = shutdown() => {}
    }
    Ok(())
}

async fn shutdown() {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("install SIGTERM handler");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

struct SocketGuard(PathBuf, fs::File);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = self.1.unlock();
    }
}

fn bind_local(path: &Path) -> io::Result<(UnixListener, SocketGuard)> {
    if !path.is_absolute() {
        return Err(io::Error::other("PIANISSIMO_WEB_SOCKET must be absolute."));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    lock.try_lock()?;
    match fs::symlink_metadata(path) {
        Ok(entry) if entry.file_type().is_socket() => {
            match std::os::unix::net::UnixStream::connect(path) {
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "Web socket already in use.",
                    ))
                }
            }
        }
        Ok(_) => return Err(io::Error::other("Web socket path already exists.")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    let guard = SocketGuard(path.into(), lock);
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, guard))
}

#[cfg(test)]
mod integration;
