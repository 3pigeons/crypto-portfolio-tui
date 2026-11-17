//! Small fork/join graphs for callers that do not need named dependency edges.
//! `settle` waits for every branch, including Result-valued nonfatal branches.
use super::Dag;
use anyhow::Result;
use std::future::Future;

macro_rules! parallel {
    ($function:ident; $($ty:ident,$future:ident,$arg:ident),+) => {
        pub async fn $function<$($ty: Send + Sync, $future: Future<Output=Result<$ty>> + Send),+>(
            $($arg: (&'static str, $future)),+
        ) -> Result<($($ty,)+)> {
            let mut dag = Dag::new();
            $(let $arg = dag.task($arg.0, $arg.1);)+
            dag.run().await?;
            Ok(($($arg.take()?,)+))
        }
    };
}
parallel!(parallel; A,FA,a,B,FB,b);
parallel!(parallel3; A,FA,a,B,FB,b,C,FC,c);
parallel!(parallel4; A,FA,a,B,FB,b,C,FC,c,D,FD,d);

pub async fn settle<A: Send + Sync, B: Send + Sync>(
    a: (&'static str, impl Future<Output = A> + Send),
    b: (&'static str, impl Future<Output = B> + Send),
) -> (A, B) {
    parallel(
        (a.0, async { Ok(a.1.await) }),
        (b.0, async { Ok(b.1.await) }),
    )
    .await
    .expect("Infallible parallel branches with distinct names")
}

pub async fn settle4<A: Send + Sync, B: Send + Sync, C: Send + Sync, D: Send + Sync>(
    a: (&'static str, impl Future<Output = A> + Send),
    b: (&'static str, impl Future<Output = B> + Send),
    c: (&'static str, impl Future<Output = C> + Send),
    d: (&'static str, impl Future<Output = D> + Send),
) -> (A, B, C, D) {
    parallel4(
        (a.0, async { Ok(a.1.await) }),
        (b.0, async { Ok(b.1.await) }),
        (c.0, async { Ok(c.1.await) }),
        (d.0, async { Ok(d.1.await) }),
    )
    .await
    .expect("Infallible parallel branches with distinct names")
}

pub async fn settle3<A: Send + Sync, B: Send + Sync, C: Send + Sync>(
    a: (&'static str, impl Future<Output = A> + Send),
    b: (&'static str, impl Future<Output = B> + Send),
    c: (&'static str, impl Future<Output = C> + Send),
) -> (A, B, C) {
    parallel3(
        (a.0, async { Ok(a.1.await) }),
        (b.0, async { Ok(b.1.await) }),
        (c.0, async { Ok(c.1.await) }),
    )
    .await
    .expect("Infallible parallel branches with distinct names")
}
