//! Ids JT uses for what happens in a voice session. Adapters mint them, since providers differ
//! in what they name (some have no reply ids at all); an adapter may reuse its provider's ids
//! where they are unique within the session. JT treats them as opaque.

use std::fmt;

use serde::Deserialize;
use serde::Serialize;

macro_rules! voice_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

voice_id!(
    /// One utterance of the user's.
    SpeechId
);
voice_id!(
    /// One reply of the voice model's.
    ReplyId
);
voice_id!(
    /// One item of the provider's copy of the conversation, such as a message or tool call.
    ItemId
);
voice_id!(
    /// One reply JT asked for; the reply that answers it names it.
    RequestId
);
