//! A reply given only as reasoning becomes the answer, for models that answer that way. JT has
//! already recorded the reasoning when its blocks ended, so the answer follows it as text blocks.

use codex_protocol::conversation::AssistantBlock;
use codex_protocol::conversation::StopReason;

use crate::stream::Current;
use crate::stream::StreamReducer;

impl StreamReducer {
    pub(crate) fn promote_thinking_only_answer(&mut self) {
        if !self.promote_thinking_only
            || !matches!(
                self.output.stop_reason,
                StopReason::Stop | StopReason::Length
            )
        {
            return;
        }
        let mut thinking = Vec::new();
        for block in &self.output.content {
            match block {
                AssistantBlock::Text(text) if !text.text.trim().is_empty() => return,
                AssistantBlock::ToolCall(_) => return,
                AssistantBlock::Thinking(block) if !block.thinking.trim().is_empty() => {
                    thinking.push(block.thinking.clone());
                }
                _ => {}
            }
        }
        for text in thinking {
            self.current = None;
            self.append_text_now(&text, None);
            if let Some(Current::Text(index)) = self.current {
                self.finish_block(index);
            }
        }
        self.current = None;
    }
}
