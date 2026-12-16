//! `lg acp --run`: each session of the editor talks to a fresh assistant
//! in this process (ADR `the-assistant-in-an-editor`, step 6).
//!
//! It needs no `lg serve`. As `lg run` does, a session opens the daemon on
//! a fresh database in a private temp folder, at its first prompt. Unlike
//! `lg run`, the daemon serves its loop on a socket in that folder, so the
//! bridge reaches it as it reaches `lg serve`: the same streams, editor
//! calls, approvals and stops. The folder goes with the session, when the
//! bridge ends.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use littleguy_acp::wire::{Line, Request, Response};
use littleguy_acp::{Daemon, DaemonError};
use littleguy_core::Config;
use tokio::sync::{mpsc, oneshot};

use super::Socket;
use crate::paths::Env;
use crate::{ServeArgs, daemon, one_shot};

/// What each session opens its assistant with.
#[derive(Debug)]
pub struct Setup {
    config: Config,
    folder: Option<PathBuf>,
    serve: ServeArgs,
    uid: u32,
}

impl Setup {
    /// The setup of `args`, read and checked as `lg run` reads its config,
    /// so a bad config fails the start, not the first prompt.
    ///
    /// # Errors
    ///
    /// Returns an error when `args` names a database, or the config does
    /// not read or has a section that a fresh assistant does not start.
    pub fn new(args: &ServeArgs, env: &Env) -> Result<Self> {
        if args.db.is_some() {
            bail!("lg acp --run takes no --db: each session gets a fresh database");
        }
        let one_shot::RunConfig { config, folder } =
            one_shot::run_config(args.config.as_deref(), None, env)?;
        crate::features::check(&config)?;
        one_shot::refuse_unstarted(&config).context("lg acp --run starts what lg run starts")?;
        let serve = crate::with_model(args, &config.model);
        Ok(Self {
            config,
            folder,
            serve,
            uid: rustix::process::getuid().as_raw(),
        })
    }
}

/// The assistant of one session, and what it holds.
#[derive(Debug)]
pub struct Fresh {
    socket: Socket,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the loop and the folder go when the session drops it"
        )
    )]
    held: Held,
}

/// The loop and the folder of a session. Both go with it.
#[derive(Debug)]
struct Held {
    /// The taps of the assistant, to stop its op.
    live: Option<Arc<daemon::live::Live>>,
    stop: Option<oneshot::Sender<()>>,
    dir: PathBuf,
}

impl Drop for Held {
    fn drop(&mut self) {
        // The editor went, so no one answers an editor call. The loop
        // takes its shutdown only between ops, so the op of the drive
        // stops first: each call that waits ends, and no later tool runs.
        if let Some(live) = self.live.take() {
            live.stop_current();
        }
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Err(error) = remove_folder(&self.dir) {
            tracing::warn!(dir = %self.dir.display(), %error, "the temp folder of a session stays");
        }
    }
}

/// How many times a drop tries to remove the folder of a session. The loop
/// stops while the drop runs, so it can still close or remove a file in
/// the folder. Then one removal fails, and the next one finds the change.
const REMOVE_TRIES: usize = 3;

/// Removes `dir` and each file in it. A folder that is gone is not an
/// error.
fn remove_folder(dir: &std::path::Path) -> std::io::Result<()> {
    let mut last = Ok(());
    for _ in 0..REMOVE_TRIES {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => last = Err(error),
        }
    }
    last
}

impl Fresh {
    /// Opens a fresh assistant with `setup`, and starts its loop.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder, the daemon or its socket does not
    /// open.
    pub async fn open(setup: &Setup) -> Result<Self> {
        let dir = one_shot::fresh_dir(&std::env::temp_dir())?;
        let (stop, stopped) = oneshot::channel::<()>();
        // From here the folder goes with `held`, also on an error.
        let mut held = Held {
            live: None,
            stop: Some(stop),
            dir: dir.clone(),
        };
        let db = dir.join("lg.db");
        let socket = dir.join("lg.sock");
        let opened = one_shot::open(
            &setup.config,
            setup.folder.as_deref(),
            &setup.serve,
            &db,
            setup.uid,
            one_shot::Trial::default(),
            None,
        )
        .await?;
        held.live = Some(opened.live());
        let listener = daemon::bind(&socket).await?;
        let (_, jobs) = daemon::jobs(setup.uid);
        let looped = daemon::run(
            opened,
            listener,
            daemon::Links::default(),
            None,
            jobs,
            async move {
                let _ = stopped.await;
            },
        );
        tokio::spawn(async move {
            if let Err(error) = looped.await {
                tracing::warn!(error = %format!("{error:#}"), "the assistant of a session stopped");
            }
            // The loop closes its files only when it ends. A file that it
            // wrote after the drop then goes too.
            if let Err(error) = remove_folder(&dir) {
                tracing::warn!(dir = %dir.display(), %error, "the temp folder of a session stays");
            }
        });
        Ok(Self {
            socket: Socket::new(socket),
            held,
        })
    }
}

#[cfg(test)]
impl Fresh {
    /// The temp folder of the session.
    fn folder(&self) -> &std::path::Path {
        &self.held.dir
    }
}

impl Daemon for Fresh {
    async fn call(&self, request: Request) -> Result<Response, DaemonError> {
        self.socket.call(request).await
    }

    async fn stream(
        &self,
        request: Request,
    ) -> Result<mpsc::Receiver<Result<Line, DaemonError>>, DaemonError> {
        self.socket.stream(request).await
    }
}

/// Serves an editor on stdin and stdout, with a fresh assistant for each
/// session.
///
/// # Errors
///
/// Returns an error when the setup fails or stdin fails.
pub async fn serve(args: &ServeArgs, env: &Env) -> Result<()> {
    let setup = Arc::new(Setup::new(args, env)?);
    let open: littleguy_acp::bridge::Opener<Fresh> = Arc::new(move |_cwd| {
        let setup = Arc::clone(&setup);
        Box::pin(async move {
            Fresh::open(&setup)
                .await
                .map_err(|error| DaemonError::Unreachable(format!("{error:#}")))
        })
    });
    let bridge = littleguy_acp::Bridge::fresh(open);
    littleguy_acp::rpc::serve(tokio::io::stdin(), tokio::io::stdout(), Arc::new(bridge)).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
