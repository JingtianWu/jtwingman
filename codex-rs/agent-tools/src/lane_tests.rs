use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use pretty_assertions::assert_eq;

use super::*;

fn task(number: usize, caller: &str) -> LaneTask {
    LaneTask {
        task: TaskId(format!("task-{number}")),
        caller: caller.to_string(),
        objective: format!("objective {number}"),
    }
}

/// Lets spawned tasks run up to their next wait.
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn the_first_task_holds_the_desktop_and_the_others_take_turns_in_order() {
    let lane = DesktopLane::default();
    let order = Arc::new(Mutex::new(Vec::new()));
    let first = lane.join(task(1, "slow thinking")).acquire().await;
    let mut waiters = Vec::new();
    for number in 2..=4 {
        let ticket = lane.join(task(number, "Codex"));
        let order = Arc::clone(&order);
        waiters.push(tokio::spawn(async move {
            let hold = ticket.acquire().await;
            order.lock().expect("order").push(number);
            drop(hold);
        }));
    }
    settle().await;
    assert_eq!(*order.lock().expect("order"), Vec::<usize>::new());

    drop(first);
    for waiter in waiters {
        waiter.await.expect("waiter");
    }

    assert_eq!(*order.lock().expect("order"), vec![2, 3, 4]);
    assert_eq!(lane.holder(), None);
}

#[tokio::test]
async fn a_waiter_is_told_its_position_and_the_holder() {
    let lane = DesktopLane::default();
    let holder = lane.join(task(1, "slow thinking")).acquire().await;
    let second = lane.join(task(2, "Claude Code"));
    let mut third = lane.join(task(3, "Codex"));

    assert_eq!(
        (second.status(), third.status()),
        (
            LaneStatus::Queued {
                position: 1,
                holder: Some(task(1, "slow thinking")),
            },
            LaneStatus::Queued {
                position: 2,
                holder: Some(task(1, "slow thinking")),
            }
        )
    );
    assert_eq!(lane.holder(), Some(task(1, "slow thinking")));
    assert_eq!(
        task(1, "slow thinking").to_string(),
        "computer_use task task-1 for slow thinking (\"objective 1\")"
    );

    drop(holder);
    assert_eq!(
        third.changed().await,
        LaneStatus::Queued {
            position: 1,
            holder: Some(task(2, "Claude Code")),
        }
    );
    assert_eq!(second.status(), LaneStatus::Holding);
}

#[tokio::test]
async fn a_cancelled_waiter_leaves_the_queue() {
    let lane = DesktopLane::default();
    let holder = lane.join(task(1, "slow thinking")).acquire().await;
    let given_up = lane.join(task(2, "Codex"));
    // A waiter whose task was cancelled while waiting: its acquiring future is dropped.
    let cancelled = tokio::spawn(lane.join(task(3, "Gemini CLI")).acquire());
    let last = lane.join(task(4, "Claude Code"));
    settle().await;

    drop(given_up);
    cancelled.abort();
    let _ = cancelled.await;

    assert_eq!(
        last.status(),
        LaneStatus::Queued {
            position: 1,
            holder: Some(task(1, "slow thinking")),
        }
    );
    drop(holder);
    let next = tokio::time::timeout(Duration::from_secs(5), last.acquire())
        .await
        .expect("the last waiter is next");
    assert_eq!(lane.holder(), Some(task(4, "Claude Code")));
    drop(next);
}

#[tokio::test]
async fn a_holder_that_dies_releases_the_desktop() {
    let lane = DesktopLane::default();
    let holding = lane.clone();
    let holder = tokio::spawn(async move {
        let _hold = holding.join(task(1, "Codex")).acquire().await;
        std::future::pending::<()>().await;
    });
    settle().await;
    assert_eq!(lane.holder(), Some(task(1, "Codex")));
    let waiter = lane.join(task(2, "slow thinking"));

    holder.abort();
    let _ = holder.await;

    let hold = tokio::time::timeout(Duration::from_secs(5), waiter.acquire())
        .await
        .expect("the desktop is free again");
    assert_eq!(lane.holder(), Some(task(2, "slow thinking")));
    drop(hold);
}

#[tokio::test]
async fn a_task_waiting_for_the_user_releases_the_desktop_and_rejoins_at_the_back() {
    let lane = DesktopLane::default();
    let asking = lane.join(task(1, "Codex")).acquire().await;
    let other = lane.join(task(2, "slow thinking"));

    // The task asks the user: the desktop goes to the next task while it waits.
    let released = asking.release();
    let other = tokio::time::timeout(Duration::from_secs(5), other.acquire())
        .await
        .expect("the next task gets the desktop");
    // The user answered: the task queues again behind what came in meanwhile.
    let third = lane.join(task(3, "Claude Code"));
    let back = released.rejoin();

    assert_eq!(
        (third.status(), back.status()),
        (
            LaneStatus::Queued {
                position: 1,
                holder: Some(task(2, "slow thinking")),
            },
            LaneStatus::Queued {
                position: 2,
                holder: Some(task(2, "slow thinking")),
            }
        )
    );
    drop(other);
    drop(third);
    let back = tokio::time::timeout(Duration::from_secs(5), back.acquire())
        .await
        .expect("the task gets the desktop back");
    assert_eq!(lane.holder(), Some(task(1, "Codex")));
    drop(back);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_holders_never_act_at_once() {
    let lane = DesktopLane::default();
    let acting = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for number in 0..16 {
        let lane = lane.clone();
        let acting = Arc::clone(&acting);
        let most = Arc::clone(&most);
        tasks.push(tokio::spawn(async move {
            for round in 0..5 {
                let hold = lane.join(task(number, "a caller")).acquire().await;
                let now = acting.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                if round % 2 == 0 {
                    tokio::task::yield_now().await;
                }
                acting.fetch_sub(1, Ordering::SeqCst);
                drop(hold);
            }
        }));
    }
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .expect("every task gets its turns")
            .expect("task");
    }

    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert_eq!(lane.holder(), None);
}

#[test]
fn the_process_has_one_lane() {
    let first = DesktopLane::process();
    let ticket = first.join(task(1, "slow thinking"));

    assert_eq!(
        DesktopLane::process().holder(),
        Some(task(1, "slow thinking"))
    );
    drop(ticket);
    assert_eq!(DesktopLane::process().holder(), None);
}

#[tokio::test]
async fn a_waiters_place_is_found_by_its_task() {
    let lane = DesktopLane::default();
    let holder = lane.join(task(1, "slow thinking")).acquire().await;
    let _second = lane.join(task(2, "Codex"));
    let _third = lane.join(task(3, "Claude Code"));

    assert_eq!(
        [1, 2, 3, 4].map(|number| lane.queued(&TaskId(format!("task-{number}")))),
        [
            None,
            Some((1, Some(task(1, "slow thinking")))),
            Some((2, Some(task(1, "slow thinking")))),
            None,
        ]
    );
    drop(holder);
    assert_eq!(lane.queued(&TaskId("task-2".to_string())), None);
}
