//! The private channel between `glide` commands and the daemon: a Unix socket on Linux and
//! macOS, a named pipe on Windows. Requests and replies are JSON lines either way.

use std::io;

use tokio::io::{AsyncRead, AsyncWrite};

pub trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

/// One connection, either end.
pub type Stream = Box<dyn Duplex>;

/// Where the daemon listens, for messages.
pub fn address() -> String {
    #[cfg(unix)]
    return glide_core::paths::socket_path().display().to_string();
    #[cfg(windows)]
    return pipe_name();
}

#[cfg(windows)]
fn pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    format!(r"\\.\pipe\glide-{user}")
}

pub async fn connect() -> io::Result<Stream> {
    #[cfg(unix)]
    {
        let s = tokio::net::UnixStream::connect(glide_core::paths::socket_path()).await?;
        Ok(Box::new(s))
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        // All instances busy: the daemon makes the next one at once.
        for _ in 0..50 {
            match ClientOptions::new().open(pipe_name()) {
                Ok(c) => return Ok(Box::new(c)),
                Err(e) if e.raw_os_error() == Some(231) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("the daemon is busy"))
    }
}

pub struct Listener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(windows)]
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

impl Listener {
    /// Fails if a daemon already listens.
    pub async fn bind() -> anyhow::Result<Listener> {
        use anyhow::{bail, Context};
        if connect().await.is_ok() {
            bail!("glide daemon is already running ({})", address());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sock = glide_core::paths::socket_path();
            let _ = std::fs::remove_file(&sock);
            let inner = tokio::net::UnixListener::bind(&sock).with_context(|| format!("binding {}", sock.display()))?;
            let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
            Ok(Listener { inner })
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(pipe_name())
                .with_context(|| format!("creating {}", pipe_name()))?;
            Ok(Listener { next })
        }
    }

    pub async fn accept(&mut self) -> io::Result<Stream> {
        #[cfg(unix)]
        {
            let (s, _) = self.inner.accept().await?;
            Ok(Box::new(s))
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            self.next.connect().await?;
            let fresh = ServerOptions::new().reject_remote_clients(true).create(pipe_name())?;
            Ok(Box::new(std::mem::replace(&mut self.next, fresh)))
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(glide_core::paths::socket_path());
    }
}
