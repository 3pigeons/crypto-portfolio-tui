//! Scoped, typed DAGs. Nodes start when their own inputs complete, without a
//! stage-wide barrier. Dropping a run cancels its outstanding futures.
use anyhow::{Context, Result, ensure};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use std::{
    collections::BTreeSet,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT_GRAPH: AtomicU64 = AtomicU64::new(1);

pub struct Dag<'a> {
    id: u64,
    jobs: Vec<Job<'a>>,
}
struct Job<'a> {
    name: &'static str,
    dependencies: Vec<(u64, usize)>,
    future: Option<BoxFuture<'a, Result<()>>>,
}

/// A typed output handle. Clones share a result, not an executing task.
pub struct Node<T> {
    graph: u64,
    index: usize,
    output: Arc<Mutex<Option<Arc<T>>>>,
}
impl<T> Clone for Node<T> {
    fn clone(&self) -> Self {
        Self {
            graph: self.graph,
            index: self.index,
            output: self.output.clone(),
        }
    }
}
impl<T> Node<T> {
    pub fn get(&self) -> Result<Arc<T>> {
        self.output
            .lock()
            .expect("DAG output lock")
            .clone()
            .context("DAG output is not available")
    }
    /// Recover an owned terminal result once the graph and its consumers finish.
    pub fn take(self) -> Result<T> {
        let value = self
            .output
            .lock()
            .expect("DAG output lock")
            .take()
            .context("DAG output is not available")?;
        Arc::try_unwrap(value).map_err(|_| anyhow::anyhow!("DAG output still has readers"))
    }
}

#[doc(hidden)]
pub trait Inputs: Send {
    type Values: Send;
    fn dependencies(&self) -> Vec<(u64, usize)>;
    fn values(&self) -> Result<Self::Values>;
}
impl<T: Send + Sync> Inputs for Node<T> {
    type Values = Arc<T>;
    fn dependencies(&self) -> Vec<(u64, usize)> {
        vec![(self.graph, self.index)]
    }
    fn values(&self) -> Result<Self::Values> {
        self.get()
    }
}
macro_rules! tuple_inputs {
    ($($name:ident:$index:tt),+) => {
        impl<$($name: Send + Sync),+> Inputs for ($(Node<$name>,)+) {
            type Values = ($(Arc<$name>,)+);
            fn dependencies(&self) -> Vec<(u64,usize)> { vec![$((self.$index.graph,self.$index.index)),+] }
            fn values(&self) -> Result<Self::Values> { Ok(($(self.$index.get()?,)+)) }
        }
    };
}
tuple_inputs!(A:0,B:1);
tuple_inputs!(A:0,B:1,C:2);
tuple_inputs!(A:0,B:1,C:2,D:3);

impl Default for Dag<'_> {
    fn default() -> Self {
        Self::new()
    }
}
impl<'a> Dag<'a> {
    pub fn new() -> Self {
        Self {
            id: NEXT_GRAPH.fetch_add(1, Ordering::Relaxed),
            jobs: Vec::new(),
        }
    }
    pub fn task<T, F>(&mut self, name: &'static str, future: F) -> Node<T>
    where
        T: Send + Sync + 'a,
        F: Future<Output = Result<T>> + Send + 'a,
    {
        self.insert(name, Vec::new(), future)
    }
    pub fn after<T, D, F, Fut>(&mut self, name: &'static str, inputs: D, build: F) -> Node<T>
    where
        T: Send + Sync + 'a,
        D: Inputs + 'a,
        F: FnOnce(D::Values) -> Fut + Send + 'a,
        Fut: Future<Output = Result<T>> + Send + 'a,
    {
        let dependencies = inputs.dependencies();
        self.insert(
            name,
            dependencies,
            async move { build(inputs.values()?).await },
        )
    }
    fn insert<T, F>(
        &mut self,
        name: &'static str,
        dependencies: Vec<(u64, usize)>,
        future: F,
    ) -> Node<T>
    where
        T: Send + Sync + 'a,
        F: Future<Output = Result<T>> + Send + 'a,
    {
        let output = Arc::new(Mutex::new(None));
        let node = Node {
            graph: self.id,
            index: self.jobs.len(),
            output: output.clone(),
        };
        self.jobs.push(Job {
            name,
            dependencies,
            future: Some(
                async move {
                    let value = future.await?;
                    *output.lock().expect("DAG output lock") = Some(Arc::new(value));
                    Ok(())
                }
                .boxed(),
            ),
        });
        node
    }
    pub async fn run(mut self) -> Result<()> {
        let mut names = BTreeSet::new();
        let mut remaining = vec![0; self.jobs.len()];
        let mut followers = vec![Vec::new(); self.jobs.len()];
        // Validate before polling any work. Handles can only point backwards
        // within this graph, so cycles and cross-graph dependencies are rejected.
        for (index, job) in self.jobs.iter().enumerate() {
            ensure!(
                !job.name.is_empty() && names.insert(job.name),
                "Duplicate or empty DAG task name"
            );
            let mut dependencies = BTreeSet::new();
            for &(graph, dependency) in &job.dependencies {
                ensure!(
                    graph == self.id && dependency < index,
                    "Invalid DAG dependency for {}",
                    job.name
                );
                if dependencies.insert(dependency) {
                    remaining[index] += 1;
                    followers[dependency].push(index);
                }
            }
        }
        let mut running = FuturesUnordered::new();
        for (index, &count) in remaining.iter().enumerate() {
            if count == 0 {
                running.push(start(index, &mut self.jobs[index]));
            }
        }
        while let Some((index, result)) = running.next().await {
            result.with_context(|| format!("Task {}", self.jobs[index].name))?;
            for &next in &followers[index] {
                remaining[next] -= 1;
                if remaining[next] == 0 {
                    running.push(start(next, &mut self.jobs[next]));
                }
            }
        }
        Ok(())
    }
}
fn start<'a>(index: usize, job: &mut Job<'a>) -> BoxFuture<'a, (usize, Result<()>)> {
    let future = job.future.take().expect("DAG task starts exactly once");
    async move { (index, future.await) }.boxed()
}
