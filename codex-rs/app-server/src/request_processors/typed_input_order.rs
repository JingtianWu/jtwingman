//! Typed realtime messages reach the session in the order they were sent, while a message whose
//! attachments are still being understood waits outside the thread's request queue, which also
//! carries the microphone's audio.

use codex_protocol::ThreadId;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use tokio::sync::oneshot;

#[derive(Default)]
struct Waiting {
    count: usize,
    last_done: Option<oneshot::Receiver<()>>,
}

#[derive(Clone, Default)]
pub(crate) struct TypedInputOrder {
    threads: Arc<Mutex<HashMap<ThreadId, Waiting>>>,
}

impl TypedInputOrder {
    /// Whether no earlier message of the thread is still waiting.
    pub(crate) fn is_idle(&self, thread_id: ThreadId) -> bool {
        !self
            .threads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&thread_id)
    }

    /// Runs `send` once every earlier waiting message of the thread has been sent.
    pub(crate) fn send_after_earlier(
        &self,
        thread_id: ThreadId,
        send: impl Future<Output = ()> + Send + 'static,
    ) {
        let (done, done_rx) = oneshot::channel();
        let earlier = {
            let mut threads = self.threads.lock().unwrap_or_else(PoisonError::into_inner);
            let waiting = threads.entry(thread_id).or_default();
            waiting.count += 1;
            waiting.last_done.replace(done_rx)
        };
        let threads = Arc::clone(&self.threads);
        tokio::spawn(async move {
            if let Some(earlier) = earlier {
                let _ = earlier.await;
            }
            send.await;
            let _ = done.send(());
            let mut threads = threads.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(waiting) = threads.get_mut(&thread_id) {
                waiting.count -= 1;
                if waiting.count == 0 {
                    threads.remove(&thread_id);
                }
            }
        });
    }
}

#[cfg(test)]
#[path = "typed_input_order_tests.rs"]
mod tests;
