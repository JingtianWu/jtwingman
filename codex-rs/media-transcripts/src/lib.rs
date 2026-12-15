//! Transcripts of videos and podcast episodes, read by JT's own code for slow thinking to answer
//! from.

mod podcast;
mod youtube;

pub use podcast::Entry;
pub use podcast::EpisodeTranscript;
pub use podcast::PodcastError;
pub use podcast::Podcasts;
pub use podcast::is_podcast_host;
pub use youtube::Snippet;
pub use youtube::Transcript;
pub use youtube::TranscriptError;
pub use youtube::VideoDetails;
pub use youtube::YouTube;
pub use youtube::format_timestamp;
pub use youtube::is_youtube_link;
pub use youtube::video_id;
