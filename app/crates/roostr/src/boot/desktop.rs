//! A computer's vault: the store running on it, or this app's own copy of the account, which
//! needs nothing else running.

use std::rc::Rc;
use std::sync::Arc;

use roostr_core::State;
use roostr_core::daemon::{DaemonBackend, DaemonConfig, token_path};
use roostr_core::harness::Harness;
use roostr_core::layout::SyncNow;
use roostr_core::mode::{self, Mode};
use roostr_replica::ReplicaBackend;

use super::Stage;

/// `--replica` or `--daemon`, else `ROOSTR_BACKEND`, else the choice made in Settings, else the
/// store on this computer where there is one.
pub fn chosen() -> Mode {
    let asked = std::env::args().skip(1).find_map(|a| match a.as_str() {
        mode::REPLICA_FLAG => Some(Mode::Replica),
        mode::DAEMON_FLAG => Some(Mode::Daemon),
        _ => None,
    });
    let has_store = || std::env::var_os("ROOSTR_API_TOKEN").is_some() || token_path().exists();
    asked
        .or_else(|| Mode::parse(&std::env::var("ROOSTR_BACKEND").ok()?))
        .or_else(mode::saved)
        .unwrap_or_else(|| if has_store() { Mode::Daemon } else { Mode::Replica })
}

/// Opens the vault chosen, or says why it can't.
pub fn open(s: &mut State) {
    s.put(Stage::Opening);
    if chosen() == Mode::Daemon {
        match DaemonConfig::from_env() {
            Ok(config) => {
                let harness = Arc::new(Harness::new(config.clone()));
                s.open(Arc::new(DaemonBackend::new(config)), Some(harness));
            }
            Err(error) => s.put(Stage::Failed(format!("{error:#}"))),
        }
        return;
    }
    let dir = ReplicaBackend::default_dir();
    let at = dir.display().to_string();
    let opening = s.rt.background(async move { ReplicaBackend::open_native(&dir).await });
    s.rt.spawn(async move |cx| {
        let opened = opening.await;
        cx.update(|s| match opened {
            // No harness: what needs a computer says so where it shows.
            Ok(backend) => {
                let again = backend.clone();
                s.sync_now = Some(SyncNow(Rc::new(move |_| again.resume())));
                s.open(Arc::new(backend), None);
            }
            Err(error) => s.put(Stage::Failed(format!("{at}: {error:#}"))),
        });
    })
    .detach();
}
