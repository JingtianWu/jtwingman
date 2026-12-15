//! The provider's copy of the conversation: context updates and appended items, each awaited
//! on its answer, with refusals that fail alone.
use super::super::maintenance::Refusal;
use super::super::maintenance::RefusalTracking;
use super::*;

impl OpenAiVoiceSession {
    /// Updates the provider's context: its copy becomes `context` by deleting what it no longer
    /// holds and creating what it lacks, each awaited on its acknowledgement. An item refused only
    /// because one it follows or answers was refused is created again once, after the last item
    /// kept.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "context updates are serialized: each diffs against the copy the last one left"
    )]
    pub(super) async fn sync_context(
        &self,
        change: ContextChange,
    ) -> Result<ContextUpdate, VoiceError> {
        let mut requests = self.context_lock.lock().await;
        let mut outcome = ContextUpdate::default();
        self.settle_context_requests(&mut requests, &mut outcome, Pass::Final)
            .await?;
        let mut unplaced = Vec::new();
        for pass in [Pass::First, Pass::Final] {
            let Changes {
                deletes,
                creates,
                unplaced: missing_anchor,
            } = self.context_changes(&change);
            if pass == Pass::First {
                unplaced = missing_anchor;
            }
            for id in &deletes {
                let request = self
                    .writer
                    .start_conversation_maintenance(
                        json!({"type": "conversation.item.delete", "item_id": id}),
                        RefusalTracking::Untracked,
                    )
                    .await
                    .map_err(classify_api_error)?;
                requests.push((Change::Delete(id.clone()), request));
            }
            for (previous, item) in creates {
                let refused = self.state().refused.clone();
                let refusals = match pass {
                    Pass::First => RefusalTracking::RetryDependencies(refused),
                    Pass::Final => RefusalTracking::Final(refused),
                };
                let request = self
                    .writer
                    .start_conversation_maintenance(
                        json!({
                            "type": "conversation.item.create",
                            "previous_item_id": previous.as_deref().unwrap_or("root"),
                            "item": item,
                        }),
                        refusals,
                    )
                    .await
                    .map_err(classify_api_error)?;
                requests.push((Change::Create(previous, item), request));
            }
            if !self
                .settle_context_requests(&mut requests, &mut outcome, pass)
                .await?
            {
                break;
            }
        }
        // Entries to insert before an item the provider no longer holds have no place.
        for id in unplaced {
            if !outcome.rejected.contains(&id) {
                outcome.rejected.push(id);
            }
        }
        Ok(outcome)
    }

    /// The deletes and creates that make the provider's copy what `change` asks for, and the
    /// inserted items left out because the item they go before is gone.
    fn context_changes(&self, change: &ContextChange) -> Changes {
        let (mut desired, removed, inserted) = match change {
            ContextChange::Replace(context) => (self.desired_items(context), None, None),
            ContextChange::Edit(edit) => {
                let desired = self
                    .entry_items(&edit.prepend)
                    .into_iter()
                    .map(|(id, item)| (id, Some(item)))
                    .collect::<Vec<_>>();
                let removed = edit
                    .remove
                    .iter()
                    .map(|id| id.0.clone())
                    .collect::<HashSet<_>>();
                let inserted = edit
                    .insert_before
                    .as_ref()
                    .map(|(before, entries)| (before.0.clone(), self.entry_items(entries)));
                (desired, Some(removed), inserted)
            }
        };
        let mut state = self.state();
        let mut unplaced = Vec::new();
        if let Some(removed) = removed {
            let prepended = desired
                .iter()
                .map(|(id, _)| id.clone())
                .collect::<HashSet<_>>();
            let mut kept = state
                .remote
                .iter()
                .filter(|id| !removed.contains(*id) && !prepended.contains(*id))
                .cloned()
                .collect::<Vec<_>>();
            let mut inserted = inserted;
            if let Some((before, items)) = &inserted
                && (!kept.contains(before) || items.iter().any(|(id, _)| id == before))
            {
                unplaced.extend(items.iter().map(|(id, _)| ItemId(id.clone())));
                inserted = None;
            }
            // A refused insertion leaves any existing copies in place.
            if let Some((_, items)) = &inserted {
                let placed = items.iter().map(|(id, _)| id).collect::<HashSet<_>>();
                kept.retain(|id| !placed.contains(id));
            }
            for id in kept {
                if let Some((before, items)) = &mut inserted
                    && *before == id
                {
                    desired.extend(items.drain(..).map(|(id, item)| (id, Some(item))));
                }
                desired.push((id, None));
            }
        }
        // An absent item without content cannot be recreated or anchor another item, and an
        // item the provider refused is never sent again.
        desired.retain(|(id, item)| match item {
            Some(item) => !state.is_refused(id, item),
            None => state.remote.contains(id),
        });
        let diff = compute_diff(
            &state.remote,
            &desired.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        );
        let items = desired.iter().cloned().collect::<HashMap<_, _>>();
        let mut deletes = diff.to_remove;
        let mut creates = diff.to_create;
        // A changed item JT created is deleted and created again; the content of an item
        // the provider made is not synced down, so it is never recreated.
        for (previous, id) in diff.kept {
            let Some(Some(wanted)) = items.get(&id) else {
                continue;
            };
            if state.created.get(&id).is_some_and(|sent| sent != wanted) {
                deletes.push(id.clone());
                creates.push((previous, id));
            }
        }
        let order = desired
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (id, index))
            .collect::<HashMap<_, _>>();
        creates.sort_by_key(|(_, id)| order.get(id));
        // An item to keep that the provider no longer has cannot be made again.
        let creates = creates
            .into_iter()
            .filter_map(|(previous, id)| Some((previous, items.get(&id)?.clone()?)))
            .collect::<Vec<_>>();
        Changes {
            deletes,
            creates,
            unplaced,
        }
    }

    /// Keep unresolved mutations across timeouts or cancelled callers. The next update must
    /// learn their outcomes before computing another diff. Returns whether a create of the
    /// first pass was refused only for a missing item, so another pass may make it.
    async fn settle_context_requests(
        &self,
        requests: &mut Vec<(Change, RealtimeConversationRequest)>,
        outcome: &mut ContextUpdate,
        pass: Pass,
    ) -> Result<bool, VoiceError> {
        tokio::time::timeout(CONTEXT_UPDATE_TIMEOUT, async {
            let mut retry = false;
            while let Some((_, request)) = requests.first_mut() {
                let reply = request.wait().await;
                if matches!(reply, Ok(None)) {
                    return Err(VoiceError::transient("context update timed out"));
                }
                let (change, _) = requests.remove(0);
                let id = match &change {
                    Change::Delete(id) => id.clone(),
                    Change::Create(_, item) | Change::Append(item) => {
                        item["id"].as_str().unwrap_or_default().to_string()
                    }
                };
                // A retry's answer supersedes any earlier refusal of the same item.
                outcome.rejected.retain(|rejected| rejected.0 != id);
                let mut state = self.state();
                match (reply, change) {
                    (Ok(Some(Ok(_))), Change::Delete(_)) => {
                        state.remote.retain(|remote| *remote != id);
                        state.created.remove(&id);
                    }
                    (Ok(Some(Ok(_))), Change::Create(previous, item)) => {
                        state.created.insert(id.clone(), item);
                        state.remote.retain(|remote| *remote != id);
                        let previous = previous.map_or(PreviousItem::First, |previous| {
                            PreviousItem::Item(ItemId(previous))
                        });
                        state.insert(id, &previous);
                    }
                    // An appended item already holds its place in the copy.
                    (Ok(Some(Ok(_))), Change::Append(_)) => {}
                    (Ok(None), _) => unreachable!("pending requests are retained above"),
                    // A refused item fails alone: it is not worth failing the session over.
                    (Ok(Some(Err(refusal))), Change::Create(_, item) | Change::Append(item)) => {
                        state.remote.retain(|remote| *remote != id);
                        state.created.remove(&id);
                        warn!("the provider refused a context item: {}", refusal.message);
                        if pass == Pass::First && refusal.awaits_another_item() {
                            retry = true;
                        } else if refusal.is_final() {
                            state.refuse(&id, &item);
                        }
                        outcome.rejected.push(ItemId(id));
                    }
                    (Ok(Some(Err(Refusal { message, .. }))), Change::Delete(_)) => {
                        warn!("the provider refused to remove a context item: {message}");
                        outcome.rejected.push(ItemId(id));
                    }
                    (Err(err), _) => {
                        warn!("a context change was cancelled: {err}");
                        outcome.rejected.push(ItemId(id));
                    }
                }
            }
            Ok(retry)
        })
        .await
        .map_err(|_| VoiceError::transient("context update timed out"))?
    }

    /// Adds `items` after the last one, each under its own event id, and waits for their
    /// answers: an answer still unknown stays tracked for the next update.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "appends join the serialized context updates"
    )]
    pub(super) async fn append_items(
        &self,
        items: Vec<Value>,
        wait: Wait,
    ) -> Result<(), VoiceError> {
        let mut requests = self.context_lock.lock().await;
        for item in items {
            let Some(id) = item["id"].as_str().map(str::to_string) else {
                continue;
            };
            if self.state().is_refused(&id, &item) {
                continue;
            }
            let refused = self.state().refused.clone();
            let request = self
                .writer
                .start_conversation_maintenance(
                    json!({"type": "conversation.item.create", "item": item}),
                    RefusalTracking::Final(refused),
                )
                .await
                .map_err(classify_api_error)?;
            {
                let mut state = self.state();
                state.created.insert(id.clone(), item.clone());
                state.insert(id, &PreviousItem::Unknown);
            }
            requests.push((Change::Append(item), request));
        }
        if wait == Wait::ForAnswers
            && let Err(err) = self
                .settle_context_requests(&mut requests, &mut ContextUpdate::default(), Pass::Final)
                .await
        {
            warn!("appended context is not answered yet: {err}");
        }
        Ok(())
    }
}

/// Whether a context update's refusals are final, or one more pass creates again what was
/// refused only for a missing item.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    First,
    Final,
}

/// What makes the provider's copy what an update asks for.
struct Changes {
    deletes: Vec<String>,
    /// Each with the item it follows; `None` is the start.
    creates: Vec<(Option<String>, Value)>,
    /// Inserted items with no place: the item they go before is gone.
    unplaced: Vec<ItemId>,
}

pub(super) enum Change {
    Delete(String),
    Create(Option<String>, Value),
    /// Created after the last item, outside a context update.
    Append(Value),
}

/// Whether adding items waits for the provider's answers before it returns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    ForAnswers,
    /// Answers are learned by the next update.
    No,
}

pub(super) enum ContextChange {
    Replace(Vec<ContextItem>),
    Edit(ContextEdit),
}
