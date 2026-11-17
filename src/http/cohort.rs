//! Related reads share bounded fan-out and per-request adaptive admission.
//! Failed members use the ordinary transport retry policy; state-version and
//! financial validation stay with adapters.
use super::*;
use anyhow::ensure;

#[derive(Clone, Debug)]
pub(crate) struct Received {
    pub value: Value,
    pub at: jiff::Timestamp,
}

impl Http {
    /// Related reads retry failed members through the ordinary transport.
    /// Callers validate state versions before publishing any quantities.
    pub(crate) async fn json_read_group(
        &self,
        requests: Vec<RequestBuilder>,
        policy: &dyn RequestPolicy,
    ) -> Result<Vec<Received>> {
        ensure!(
            !requests.is_empty() && requests.len() <= 1024,
            "Invalid HTTP read group size"
        );
        let origin = requests[0]
            .try_clone()
            .context("Cannot inspect HTTP read group")?
            .build()
            .map_err(|error| error.without_url())?
            .url()
            .origin();
        let adapter = policy.admission().burst();
        let provider = self.providers.endpoint(origin.ascii_serialization());
        let concurrency = provider
            .request("http", None)
            .ceiling()
            .min(adapter.ceiling());
        let requests = requests
            .into_iter()
            .map(|request| {
                let request = request.build().map_err(|error| error.without_url())?;
                ensure!(
                    request.url().origin() == origin,
                    "HTTP read group must use one provider origin"
                );
                Ok(RequestBuilder::from_parts(self.client.clone(), request))
            })
            .collect::<Result<Vec<_>>>()?;
        let jobs = requests
            .into_iter()
            .map(|request| {
                let adapter = &adapter;
                async move {
                    let value = self.json_with_policy(request, Some(adapter)).await?;
                    Ok(Received {
                        value,
                        at: jiff::Timestamp::now(),
                    })
                }
            })
            .collect::<Vec<_>>();
        crate::scheduling::try_ordered(concurrency, jobs).await
    }
}

#[cfg(test)]
mod tests;
