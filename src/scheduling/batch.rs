//! Combine requests from ready branches of one scoped operation. The caller
//! supplies transport, chunking and validation; no timer or detached worker is
//! involved. Dependent requests enter the next batch after their replies arrive.
use anyhow::{Context, Result, ensure};
use std::{
    future::{Future, poll_fn},
    pin::pin,
    sync::{Arc, Mutex},
    task::Poll,
};
use tokio::sync::oneshot;

struct Pending<Input, Output> {
    inputs: Vec<Input>,
    reply: oneshot::Sender<Vec<Output>>,
}

pub struct ReadBatch<Input, Output> {
    pending: Arc<Mutex<Vec<Pending<Input, Output>>>>,
}
impl<Input, Output> Clone for ReadBatch<Input, Output> {
    fn clone(&self) -> Self {
        Self {
            pending: self.pending.clone(),
        }
    }
}
impl<Input, Output> Default for ReadBatch<Input, Output> {
    fn default() -> Self {
        Self {
            pending: Arc::new(Mutex::new(Vec::new())),
        }
    }
}
impl<Input, Output> ReadBatch<Input, Output> {
    /// Submit only from branches of the future passed to `run`.
    pub async fn read(&self, inputs: Vec<Input>) -> Result<Vec<Output>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let (reply, response) = oneshot::channel();
        self.pending
            .lock()
            .expect("read batch lock")
            .push(Pending { inputs, reply });
        response.await.context("Read batch cancelled")
    }

    /// Poll every ready branch, execute its combined requests serially, route
    /// replies back in order, then resume the branches. API waits do not prevent
    /// ready RPC work from being dispatched. Any error cancels the whole scope.
    pub async fn run<T, Work, Execute, Reply>(&self, work: Work, mut execute: Execute) -> Result<T>
    where
        Work: Future<Output = Result<T>>,
        Execute: FnMut(Vec<Input>) -> Reply,
        Reply: Future<Output = Result<Vec<Output>>>,
    {
        enum Step<T, Input, Output> {
            Complete(Result<T>),
            Flush(Vec<Pending<Input, Output>>),
        }
        let mut work = pin!(work);
        loop {
            let step = poll_fn(|cx| {
                if let Poll::Ready(result) = work.as_mut().poll(cx) {
                    return Poll::Ready(Step::Complete(result));
                }
                let pending = std::mem::take(&mut *self.pending.lock().expect("read batch lock"));
                if pending.is_empty() {
                    Poll::Pending
                } else {
                    Poll::Ready(Step::Flush(pending))
                }
            })
            .await;
            let pending = match step {
                Step::Complete(result) => return result,
                Step::Flush(pending) => pending,
            };
            let mut inputs = Vec::new();
            let mut recipients = Vec::new();
            for request in pending {
                // A cancelled branch must not cause an otherwise unused read.
                if request.reply.is_closed() {
                    continue;
                }
                recipients.push((request.inputs.len(), request.reply));
                inputs.extend(request.inputs);
            }
            if inputs.is_empty() {
                continue;
            }
            let count = inputs.len();
            let outputs = execute(inputs).await?;
            ensure!(outputs.len() == count, "Incomplete read batch response");
            let mut outputs = outputs.into_iter();
            for (count, recipient) in recipients {
                let _ = recipient.send(outputs.by_ref().take(count).collect());
            }
        }
    }
}
