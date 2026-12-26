//! The module task and the helpers that start, watch and log it.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll, Waker};

use rustworld_mesh::State;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinError, JoinHandle};

use crate::ctx::Ctx;
use crate::event::{Delivery, NetEvent};
use crate::module::{Module, ModuleError};

use super::slot::{Exit, Internal};
use super::{SHUTDOWN_GRACE, TARGET};

pub(super) fn read_snapshot(snapshot: &RwLock<Arc<State>>) -> Arc<State> {
    snapshot
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// The module task: `init`, then one delivery at a time until `Shutdown`, the inbox closes or `handle` returns
/// [`ModuleError::Fatal`]. Internal requests (reload-config, save-state) go first.
///
/// A `LogRecord` is handled inside [`rustworld_log::subscribe::handling_log_record`], which marks this task so that
/// the records the module logs while handling it are not delivered back to it (no feedback loop).
pub(super) async fn run_module(
    mut module: Box<dyn Module>,
    ctx: Ctx,
    mut inbox: mpsc::Receiver<Delivery>,
    mut internal: mpsc::Receiver<Internal>,
    mut paused: watch::Receiver<bool>,
) -> Exit {
    let instance = ctx.instance().to_owned();
    if let Err(e) = module.init(&ctx).await {
        tracing::error!(target: TARGET, instance = %instance, "module {instance} init failed: {e}");
        return Exit::InitFailed(e.to_string());
    }
    loop {
        tokio::select! {
            biased;
            Some(req) = internal.recv() => match req {
                Internal::ReloadConfig { table, reply } => {
                    reload_config(module.as_mut(), &ctx, &instance, &table, reply);
                }
                Internal::SaveState { reply } => {
                    let _ = reply.send(module.save_state());
                    if !pause(module.as_mut(), &ctx, &instance, &mut internal, &mut paused).await {
                        break;
                    }
                }
            },
            d = inbox.recv() => {
                let Some(d) = d else { break };
                let last = matches!(d.event, NetEvent::Shutdown { .. });
                let own_log = matches!(d.event, NetEvent::LogRecord { .. });
                // `handle` returns a lazy future (nothing runs until it is polled), so for a `LogRecord` the whole
                // handler runs inside the task-local scope below.
                let handled = module.handle(&ctx, d);
                let result = if own_log {
                    rustworld_log::subscribe::handling_log_record(&instance, handled).await
                } else {
                    handled.await
                };
                match result {
                    Err(ModuleError::Fatal(e)) => {
                        tracing::error!(target: TARGET, instance = %instance, "module {instance} stopped itself: {e}");
                        return Exit::Fatal(e);
                    }
                    Err(e) => log_module_error(&instance, "handle", &e),
                    Ok(()) => {}
                }
                if last {
                    break;
                }
            }
        }
    }
    Exit::Stopped
}

pub(super) fn reload_config(
    module: &mut dyn Module,
    ctx: &Ctx,
    instance: &str,
    table: &toml::Table,
    reply: oneshot::Sender<Result<(), String>>,
) {
    let result = module.reload_config(ctx, table);
    if let Err(e) = &result {
        log_module_error(instance, "reload_config", e);
    }
    let _ = reply.send(result.map_err(|e| e.to_string()));
}

/// The pause after a save-state answer: while the paused flag is up, handles internal requests only, so nothing
/// changes the saved state. `true` once the flag is down (at once if [`ModuleHost::resume_all`] already ran);
/// `false` if the control channel or the flag closed (the module was torn down).
async fn pause(
    module: &mut dyn Module,
    ctx: &Ctx,
    instance: &str,
    internal: &mut mpsc::Receiver<Internal>,
    paused: &mut watch::Receiver<bool>,
) -> bool {
    loop {
        tokio::select! {
            biased;
            req = internal.recv() => match req {
                None => return false,
                Some(Internal::SaveState { reply }) => {
                    let _ = reply.send(module.save_state());
                }
                Some(Internal::ReloadConfig { table, reply }) => {
                    reload_config(module, ctx, instance, &table, reply);
                }
            },
            resumed = paused.wait_for(|p| !*p) => return resumed.is_ok(),
        }
    }
}

fn log_module_error(instance: &str, during: &str, e: &ModuleError) {
    tracing::error!(target: TARGET, instance, "module {instance}: {during}: {e}");
}

/// Aborts `task` if it has not ended within [`SHUTDOWN_GRACE`]. Its end is logged by [`ModuleHost::reap`].
pub(super) fn spawn_watchdog(instance: String, task: AbortHandle) {
    tokio::spawn(async move {
        tokio::time::sleep(SHUTDOWN_GRACE).await;
        if !task.is_finished() {
            tracing::warn!(target: TARGET, instance = %instance, "module {instance} did not stop in time; aborted");
            task.abort();
        }
    });
}

/// Logs the end of a stopping module's task when its slot is replaced before [`ModuleHost::reap`] saw it end.
pub(super) fn spawn_exit_logger(instance: String, task: JoinHandle<Exit>) {
    tokio::spawn(async move { log_stop(&instance, task.await) });
}

/// Logs how a `Stopping` module's task ended: INFO when it stopped after `Shutdown`.
pub(super) fn log_stop(instance: &str, result: Result<Exit, JoinError>) {
    match result {
        Ok(_) => tracing::info!(target: TARGET, instance, "module {instance} stopped"),
        Err(e) if e.is_panic() => tracing::error!(
            target: TARGET,
            instance,
            "module {instance} panicked while shutting down: {}",
            panic_message(e.into_panic())
        ),
        // Aborted by the watchdog, which logged it.
        Err(_) => tracing::debug!(target: TARGET, instance, "module {instance} task aborted"),
    }
}

/// The result of a finished task without awaiting it; gives the handle back if it is not ready after all.
pub(super) fn take_result<T>(
    mut task: JoinHandle<T>,
) -> Result<Result<T, JoinError>, JoinHandle<T>> {
    let mut cx = Context::from_waker(Waker::noop());
    match Pin::new(&mut task).poll(&mut cx) {
        Poll::Ready(result) => Ok(result),
        Poll::Pending => Err(task),
    }
}

pub(super) fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<non-string panic payload>".to_owned()
    }
}
