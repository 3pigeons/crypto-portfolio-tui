//! Background requests never block terminal input or portfolio publication.
use super::{ActivityClient, ActivityData, Transaction};
use anyhow::Result;
use tokio::task::JoinHandle;
pub enum ActivityUpdate {
    Refreshed(ActivityData),
    Details {
        wallet_key: String,
        signature: String,
        result: Result<Box<Transaction>>,
    },
    Failed(String),
}
pub struct ActivityJobs {
    pub client: ActivityClient,
    refresh: Option<JoinHandle<ActivityData>>,
    details: Option<JoinHandle<ActivityUpdate>>,
}
impl ActivityJobs {
    pub fn new(client: ActivityClient) -> Self {
        Self {
            client,
            refresh: None,
            details: None,
        }
    }
    pub fn refresh(&mut self, data: ActivityData) -> bool {
        if self.refresh.is_some() {
            return false;
        }
        let client = self.client.clone();
        self.refresh = Some(tokio::spawn(async move { client.refresh(data).await }));
        true
    }
    pub fn details(&mut self, wallet_key: String, signature: String) {
        if let Some(task) = self.details.take() {
            task.abort();
        }
        let client = self.client.clone();
        self.details = Some(tokio::spawn(async move {
            let result = client.details(&wallet_key, &signature).await.map(Box::new);
            ActivityUpdate::Details {
                wallet_key,
                signature,
                result,
            }
        }));
    }
    pub async fn poll(&mut self) -> Vec<ActivityUpdate> {
        let mut updates = Vec::new();
        if self.refresh.as_ref().is_some_and(|t| t.is_finished()) {
            updates.push(match self.refresh.take().unwrap().await {
                Ok(data) => ActivityUpdate::Refreshed(data),
                Err(error) => ActivityUpdate::Failed(format!("Activity refresh failed: {error}")),
            });
        }
        if self.details.as_ref().is_some_and(|t| t.is_finished()) {
            updates.push(match self.details.take().unwrap().await {
                Ok(update) => update,
                Err(error) => ActivityUpdate::Failed(format!("Activity details failed: {error}")),
            });
        }
        updates
    }
}
impl Drop for ActivityJobs {
    fn drop(&mut self) {
        if let Some(task) = &self.refresh {
            task.abort();
        }
        if let Some(task) = &self.details {
            task.abort();
        }
    }
}
