use async_trait::async_trait;

use crate::driver::{FstopConfig, FstopEndpoints, FstopLifecycle};
use crate::error::SmokeyError;

/// Optional FSTOP CLI lifecycle adapter for Smokey.
#[derive(Debug, Default)]
pub struct FstopCliAdapter;

#[async_trait]
impl FstopLifecycle for FstopCliAdapter {
    async fn bring_up(&self, _cfg: &FstopConfig) -> Result<FstopEndpoints, SmokeyError> {
        Err(SmokeyError::Fstop(
            "FSTOP lifecycle adapter implementation pending Track D (ADR-0005)".to_string(),
        ))
    }

    async fn tear_down(&self, _project: &str, _cfg: &FstopConfig) -> Result<(), SmokeyError> {
        Err(SmokeyError::Fstop(
            "FSTOP teardown implementation pending Track D (ADR-0005)".to_string(),
        ))
    }
}
