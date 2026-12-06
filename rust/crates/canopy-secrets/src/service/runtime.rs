use super::Service;
use crate::transport::serve_connection;
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::{
    net::UnixListener,
    sync::watch,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval_at},
};

impl Service {
    /// Accepts one request per connection and waits for accepted work at shutdown.
    pub async fn serve(
        self: Arc<Self>,
        listener: UnixListener,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let (stop, signal) = watch::channel(false);
        let mut tasks = JoinSet::new();
        tasks.spawn(
            self.clone()
                .maintenance(Duration::from_secs(60), true, signal.clone()),
        );
        tasks.spawn(
            self.clone()
                .maintenance(Duration::from_secs(300), false, signal),
        );
        tokio::pin!(shutdown);
        let result = loop {
            tokio::select! {
                _ = &mut shutdown => break Ok(()),
                connection = listener.accept() => {
                    let stream = match connection {Ok((stream,_)) => stream, Err(e) if e.kind()==io::ErrorKind::Interrupted => continue, Err(e) => break Err(e)};
                    let service=self.clone();
                    tasks.spawn(async move {
                        let _ = serve_connection(stream, |request| async move { Ok(service.handle(request).await) }).await;
                    });
                }
                Some(_) = tasks.join_next() => {}
            }
        };
        drop(listener);
        let _ = stop.send(true);
        while tasks.join_next().await.is_some() {}
        result
    }

    async fn maintenance(
        self: Arc<Self>,
        period: Duration,
        sync: bool,
        mut stop: watch::Receiver<bool>,
    ) {
        let mut timer = interval_at(Instant::now() + period, period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _=stop.changed()=>return,
                _=timer.tick()=>{}
            }
            let result = if sync {
                self.tick().await
            } else {
                let mut state = self.state.lock().await;
                if state.writer.store.unpushed > 0 {
                    state.writer.store.push().await
                } else {
                    Ok(())
                }
            };
            if let Err(error) = result {
                let operation = if sync { "sink sync" } else { "push" };
                (self.log)(&format!("secrets: {operation} failed: {error}"));
            }
        }
    }
}
