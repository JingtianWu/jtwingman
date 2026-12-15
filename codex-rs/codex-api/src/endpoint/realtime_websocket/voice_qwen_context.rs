//! Append-only context, retaining each mutation until its acknowledgement is known.
use super::super::maintenance::RealtimeConversationRequest;
use super::super::maintenance::RefusalTracking;
use super::*;

/// The text a user `input_text` item carries for one entry: the user's own words as they are,
/// anything else as backend context. Qwen takes no assistant items, tool calls or images, so
/// JT's words are context too.
pub(super) fn entry_text(entry: &ConversationEntry) -> Option<String> {
    let texts = |content: &[EntryContent]| {
        let text = content
            .iter()
            .filter_map(|block| match block {
                EntryContent::Text { text } => Some(text.as_str()),
                EntryContent::Image { .. } | EntryContent::Audio { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        (!text.trim().is_empty()).then_some(text)
    };
    match &entry.body {
        EntryBody::Message(MessageEntry {
            role: MessageRole::User,
            content,
            ..
        }) => texts(content),
        EntryBody::Message(MessageEntry {
            role: MessageRole::Assistant,
            content,
            ..
        }) => texts(content).map(|text| {
            format!(
                "{BACKEND_TEXT_PREFIX}{}",
                json!({"role": "assistant", "text": text})
            )
        }),
        EntryBody::Context(ContextEntry { content, .. }) => {
            texts(content).map(|text| format!("{BACKEND_TEXT_PREFIX}{text}"))
        }
        EntryBody::ToolResult(result) => tool_output_text(&result.output).map(|text| {
            format!(
                "{BACKEND_TEXT_PREFIX}{}",
                json!({"role": "tool", "text": text})
            )
        }),
        EntryBody::ToolCall(_)
        | EntryBody::Thinking(_)
        | EntryBody::AgentMessage(_)
        | EntryBody::HostedTool(_)
        | EntryBody::Compaction(_)
        | EntryBody::Configuration(_)
        | EntryBody::Provider(_) => None,
    }
}

/// A result's text; Qwen's function output is text only.
pub(super) fn tool_output_text(output: &ToolOutput) -> Option<String> {
    let text = match output {
        ToolOutput::Text(text) => text.clone(),
        ToolOutput::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                ToolOutputBlock::Text { text } => Some(text.clone()),
                ToolOutputBlock::Audio { .. } => serde_json::to_string(block).ok(),
                ToolOutputBlock::Image { .. } | ToolOutputBlock::ProviderState(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    (!text.is_empty()).then_some(text)
}

/// The provider id JT gives an entry's item.
pub(super) fn entry_item_id(entry: &ConversationEntry) -> String {
    let entry_id = entry
        .id
        .clone()
        .unwrap_or_else(|| serde_json::to_string(&entry.body).unwrap_or_default());
    item_id(&entry_id, 0)
}

impl SessionState {
    fn push_remote(&mut self, id: String) {
        if !self.remote.contains(&id) {
            self.remote.push(id);
        }
    }

    /// Normalize provider-assigned ids before both maintenance and JT see an echo.
    pub(super) fn observe(&mut self, message: &mut Value) {
        if message["type"] == "conversation.item.created" {
            let item = &message["item"];
            if item["status"] == "completed" {
                let index = self
                    .sent
                    .iter()
                    .position(|(sent, _)| sent["id"] == item["id"])
                    .or_else(|| {
                        self.sent.iter().position(|(sent, _)| {
                            sent["type"] == item["type"]
                                && if item["type"] == "function_call_output" {
                                    sent["call_id"] == item["call_id"]
                                } else {
                                    sent["role"] == item["role"]
                                        && sent["content"] == item["content"]
                                }
                        })
                    });
                if let Some(index) = index {
                    let (sent, text) = self.sent.remove(index);
                    let ours = sent["id"].as_str().unwrap_or_default().to_string();
                    if let Some(id) = item["id"].as_str()
                        && id != ours
                    {
                        self.aliases.insert(id.to_string(), ours.clone());
                    }
                    self.created.insert(ours.clone(), text);
                    message["item"]["id"] = json!(ours);
                }
            }
        }
        for key in ["item_id", "previous_item_id"] {
            if let Some(ours) = message[key].as_str().and_then(|id| self.aliases.get(id)) {
                message[key] = json!(ours);
            }
        }
        if let Some(ours) = message["item"]["id"]
            .as_str()
            .and_then(|id| self.aliases.get(id))
        {
            message["item"]["id"] = json!(ours);
        }
        if message["type"] == "conversation.item.created" {
            if let Some(id) = message["item"]["id"].as_str() {
                // A pending local item is not accepted until its completed echo.
                if !self.sent.iter().any(|(sent, _)| sent["id"] == id) {
                    self.push_remote(id.to_string());
                }
            }
        } else if message["type"] == "input_audio_buffer.committed"
            && let Some(id) = message["item_id"].as_str()
        {
            self.push_remote(id.to_string());
        }
    }
}

pub(super) enum ContextChange {
    Replace(Vec<ContextItem>),
    Edit(ContextEdit),
}

impl QwenVoiceSession {
    /// The item an entry becomes. A result of a call Qwen's model made on this connection stays
    /// in the provider's result field; any other, background work's news among them, goes as a
    /// labelled `[BACKEND]` message.
    fn entry_item(&self, entry: &ConversationEntry, id: &str, text: &str) -> Value {
        if let EntryBody::ToolResult(result) = &entry.body
            && let Some(call_id) = result
                .call_id
                .as_deref()
                .filter(|call_id| self.state().issued.contains(*call_id))
        {
            return json!({
                "id": id, "type": "function_call_output", "call_id": wire_call_id(call_id),
                "output": tool_output_text(&result.output).unwrap_or_default(),
            });
        }
        json!({"id": id, "type": "message", "role": "user",
            "content": [{"type": "input_text", "text": text}]})
    }

    pub(super) async fn append_item(
        &self,
        item: Value,
        text: String,
        requests: &mut Vec<(String, RealtimeConversationRequest)>,
    ) -> Result<(), VoiceError> {
        let id = item["id"].as_str().unwrap_or_default().to_string();
        {
            let mut state = self.state();
            if state.remote.contains(&id)
                || state.sent.iter().any(|(sent, _)| sent["id"] == id)
                || state.refused.contains(&ItemId(id.clone()))
            {
                return Ok(());
            }
            state.sent.push((item.clone(), text));
        }
        let refused = self.state().refused.clone();
        match self
            .writer
            .start_conversation_maintenance(
                json!({"type": "conversation.item.create", "item": item}),
                RefusalTracking::Final(refused),
            )
            .await
        {
            Ok(request) => requests.push((id, request)),
            Err(err) => {
                self.state().sent.retain(|(sent, _)| sent["id"] != id);
                return Err(classify_api_error(err));
            }
        }
        Ok(())
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "context mutations are serialized and retain their pending acknowledgements"
    )]
    pub(super) async fn append_entries(
        &self,
        entries: &[ConversationEntry],
    ) -> Result<(), VoiceError> {
        let mut requests = self.context_lock.lock().await;
        for entry in entries {
            let Some(text) = entry_text(entry) else {
                continue;
            };
            let Some(id) = self.item_ids(entry).into_iter().next() else {
                continue;
            };
            self.append_item(self.entry_item(entry, &id.0, &text), text, &mut requests)
                .await?;
        }
        Ok(())
    }

    /// Appends `entries` and waits, for a bounded time, for Qwen's answers; an answer still
    /// unknown stays tracked for the next update.
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "context mutations are serialized and retain their pending acknowledgements"
    )]
    pub(super) async fn append_and_wait(
        &self,
        entries: &[ConversationEntry],
    ) -> Result<(), VoiceError> {
        self.append_entries(entries).await?;
        let mut requests = self.context_lock.lock().await;
        if let Err(err) = self
            .settle_context(&mut requests, &mut ContextUpdate::default())
            .await
        {
            tracing::warn!("appended context is not answered yet: {err}");
        }
        Ok(())
    }

    /// A timeout leaves the request in place: a retry first learns its outcome.
    async fn settle_context(
        &self,
        requests: &mut Vec<(String, RealtimeConversationRequest)>,
        outcome: &mut ContextUpdate,
    ) -> Result<(), VoiceError> {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some((_, request)) = requests.first_mut() {
                let reply = request.wait().await;
                if matches!(reply, Ok(None)) {
                    return Err(VoiceError::transient("context update timed out"));
                }
                let (id, _) = requests.remove(0);
                let mut state = self.state();
                match reply {
                    Ok(Some(Ok(_))) => {}
                    Ok(None) => unreachable!("pending requests are retained above"),
                    // A refused item fails alone; one the provider found invalid is never sent
                    // again.
                    Ok(Some(Err(refusal))) => {
                        tracing::warn!("Qwen refused a context item: {}", refusal.message);
                        state.sent.retain(|(sent, _)| sent["id"] != id);
                        if refusal.is_final() {
                            state.refused.insert(ItemId(id.clone()));
                        }
                        outcome.rejected.push(ItemId(id));
                    }
                    Err(err) => {
                        tracing::warn!("a context change was cancelled: {err}");
                        state.sent.retain(|(sent, _)| sent["id"] != id);
                        outcome.rejected.push(ItemId(id));
                    }
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| VoiceError::transient("context update timed out"))?
    }

    #[expect(
        clippy::await_holding_invalid_type,
        reason = "context mutations are serialized and retain their pending acknowledgements"
    )]
    pub(super) async fn sync_context(
        &self,
        change: ContextChange,
    ) -> Result<ContextUpdate, VoiceError> {
        let mut requests = self.context_lock.lock().await;
        let mut outcome = ContextUpdate::default();
        self.settle_context(&mut requests, &mut outcome).await?;
        let prepend_blocked =
            matches!(&change, ContextChange::Edit(_)) && !self.state().remote.is_empty();
        let desired = match change {
            ContextChange::Replace(context) => context,
            ContextChange::Edit(edit) => {
                let removed: HashSet<_> = edit.remove.into_iter().map(|id| id.0).collect();
                let mut desired: Vec<_> =
                    edit.prepend.into_iter().map(ContextItem::Entry).collect();
                let prepended: HashSet<_> = desired
                    .iter()
                    .filter_map(|item| match item {
                        ContextItem::Entry(entry) => {
                            self.item_ids(entry).into_iter().next().map(|id| id.0)
                        }
                        ContextItem::Keep(_) => None,
                    })
                    .collect();
                desired.extend(
                    self.state()
                        .remote
                        .iter()
                        .filter(|id| !removed.contains(*id) && !prepended.contains(*id))
                        .cloned()
                        .map(|id| ContextItem::Keep(ItemId(id))),
                );
                desired
            }
        };
        let desired: Vec<_> = desired
            .into_iter()
            .filter_map(|item| match item {
                ContextItem::Keep(id) => {
                    self.state().remote.contains(&id.0).then_some((id.0, None))
                }
                ContextItem::Entry(entry) => self
                    .item_ids(&entry)
                    .into_iter()
                    .next()
                    .filter(|id| !self.state().refused.contains(id))
                    .map(|id| (id.0, Some(entry))),
            })
            .collect();
        let remote = self.state().remote.clone();
        let desired_ids: Vec<_> = desired.iter().map(|(id, _)| id.clone()).collect();
        let diff = super::super::voice_items::compute_diff(&remote, &desired_ids);
        outcome
            .rejected
            .extend(diff.to_remove.into_iter().map(ItemId));
        let last_existing = desired.iter().rposition(|(id, _)| remote.contains(id));
        for (index, (id, entry)) in desired.into_iter().enumerate() {
            let Some(entry) = entry else { continue };
            let Some(text) = entry_text(&entry) else {
                continue;
            };
            if remote.contains(&id) {
                if self
                    .state()
                    .created
                    .get(&id)
                    .is_some_and(|sent| sent != &text)
                {
                    outcome.rejected.push(ItemId(id));
                }
            } else if prepend_blocked || last_existing.is_some_and(|last| index < last) {
                outcome.rejected.push(ItemId(id));
            } else {
                self.append_item(self.entry_item(&entry, &id, &text), text, &mut requests)
                    .await?;
                outcome.rejected.retain(|rejected| rejected.0 != id);
            }
        }
        self.settle_context(&mut requests, &mut outcome).await?;
        let mut seen = HashSet::new();
        outcome.rejected.retain(|item| seen.insert(item.clone()));
        Ok(outcome)
    }
}
