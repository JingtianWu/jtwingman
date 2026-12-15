use std::future::Future;
use std::pin::Pin;

use codex_history::entry::NewEntry;

/// Future returned when an extension asks the host to inject model-visible input.
pub type EntryInjectionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), Vec<NewEntry>>> + Send + 'a>>;

/// Host-provided helper for extensions that need to steer the active model turn.
///
/// Implementations should inject the supplied entries into the active turn when one can
/// accept same-turn model input. If injection is unavailable, they return the unchanged
/// entries to the caller.
pub trait EntryInjector: Send + Sync {
    fn inject_entries<'a>(&'a self, entries: Vec<NewEntry>) -> EntryInjectionFuture<'a>;
}

/// Injector used when a host does not expose same-turn model steering.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopEntryInjector;

impl EntryInjector for NoopEntryInjector {
    fn inject_entries<'a>(&'a self, entries: Vec<NewEntry>) -> EntryInjectionFuture<'a> {
        Box::pin(std::future::ready(Err(entries)))
    }
}
