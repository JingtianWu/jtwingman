use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredProjectRoot {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredProject {
    pub id: String,
    pub name: String,
    pub roots: Vec<StoredProjectRoot>,
    pub metadata: BTreeMap<String, String>,
    pub position: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub recency_at_ms: Option<i64>,
}
