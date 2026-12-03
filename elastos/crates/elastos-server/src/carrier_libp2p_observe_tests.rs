//! Test-only barriers at the transport and owner boundaries.
use super::*;
use libp2p::core::transport::{
    DialOpts as TransportDialOpts, ListenerId, TransportError, TransportEvent,
};
#[derive(Clone, Debug)]
pub(super) enum Event {
    Dial(Multiaddr),
    CloseRequested(ConnectionId),
    Incoming(ConnectionId),
    Terminal(ConnectionId),
    HandlerStarted(ConnectionId, tokio::task::Id),
    HandlerFinished(ConnectionId, tokio::task::Id),
    Established(PeerId, ConnectionId),
}
pub fn attempt_complete(events: &[Event]) -> bool {
    events.iter().any(|e|matches!(e,Event::Incoming(_))) && events.iter().filter_map(|e|match e {Event::Incoming(id)=>Some(id),_=>None}).all(|id|events.iter().any(|e|matches!(e,Event::Terminal(done) if done==id)))
        && events.iter().filter_map(|e|match e {Event::HandlerStarted(conn,id)=>Some((conn,id)),_=>None}).all(|(conn,id)|events.iter().any(|e|matches!(e,Event::HandlerFinished(done_conn,done_id) if done_conn==conn && done_id==id)))
}
#[derive(Default)]
pub(super) struct Observations {
    pub events: StdMutex<Vec<Event>>,
    changed: tokio::sync::Notify,
}
impl Observations {
    pub fn push(&self, event: Event) {
        self.events.lock().unwrap().push(event);
        self.changed.notify_waiters();
    }
    pub fn snapshot(&self) -> Vec<Event> {
        self.events.lock().unwrap().clone()
    }
    pub async fn wait(&self, predicate: impl Fn(&[Event]) -> bool) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = self.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if predicate(&self.snapshot()) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .context("Carrier observation barrier")?;
        Ok(())
    }
}
pub(super) struct ObservedTransport<T> {
    pub inner: T,
    pub observations: Arc<Observations>,
}
impl<T: Transport + Unpin> Transport for ObservedTransport<T> {
    type Output = T::Output;
    type Error = T::Error;
    type Dial = T::Dial;
    type ListenerUpgrade = T::ListenerUpgrade;
    fn listen_on(
        &mut self,
        id: ListenerId,
        addr: Multiaddr,
    ) -> std::result::Result<(), TransportError<Self::Error>> {
        self.inner.listen_on(id, addr)
    }
    fn remove_listener(&mut self, id: ListenerId) -> bool {
        self.inner.remove_listener(id)
    }
    fn dial(
        &mut self,
        addr: Multiaddr,
        opts: TransportDialOpts,
    ) -> std::result::Result<Self::Dial, TransportError<Self::Error>> {
        self.observations.push(Event::Dial(addr.clone()));
        self.inner.dial(addr, opts)
    }
    fn poll(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<TransportEvent<Self::ListenerUpgrade, Self::Error>> {
        Pin::new(&mut self.get_mut().inner).poll(cx)
    }
}
