use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn a_later_message_waits_for_an_earlier_one_still_being_understood() {
    let order = TypedInputOrder::default();
    let thread_id = ThreadId::new();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (release, released) = oneshot::channel::<()>();
    let (finished, all_sent) = oneshot::channel::<()>();

    let first = Arc::clone(&sent);
    order.send_after_earlier(thread_id, async move {
        let _ = released.await;
        first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push("with attachments");
    });
    let idle_while_waiting = order.is_idle(thread_id);
    let second = Arc::clone(&sent);
    order.send_after_earlier(thread_id, async move {
        second
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push("typed after");
        let _ = finished.send(());
    });
    tokio::task::yield_now().await;
    let before_release = sent.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let _ = release.send(());
    let _ = all_sent.await;
    // The last job leaves the thread idle once its bookkeeping is done.
    for _ in 0..100 {
        if order.is_idle(thread_id) {
            break;
        }
        tokio::task::yield_now().await;
    }

    assert_eq!(
        (
            idle_while_waiting,
            before_release,
            sent.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            order.is_idle(thread_id),
        ),
        (
            false,
            Vec::<&str>::new(),
            vec!["with attachments", "typed after"],
            true,
        )
    );
}
