use std::sync::Arc;

use race_core::error::Error;
use tokio::sync::{mpsc, Mutex};
use tokio::time::{timeout, Duration, Instant};
use tracing::{error, warn};

use crate::common::Attachable;
use race_transactor_frames::{EventFrame, EventFrameKind};
use crate::common::EventSubscriptions;
use crate::utils::addr_shorthand;

const EVENT_BUS_SLOW_SEND_WARN_MS: u64 = 200;
const EVENT_BUS_BLOCKED_SEND_WARN_MS: u64 = 2_000;

/// An event bus that passes the events between different components.
#[derive(Clone)]
pub struct EventBus {
    #[allow(unused)]
    addr: String,
    tx: mpsc::Sender<EventFrame>,
    attached_txs: Arc<Mutex<Vec<(String, mpsc::Sender<EventFrame>, EventSubscriptions)>>>,
}

impl EventBus {
    pub fn new(addr: String) -> Self {
        let (tx, mut rx) = mpsc::channel::<EventFrame>(100);
        let txs: Arc<Mutex<Vec<(String, mpsc::Sender<EventFrame>, EventSubscriptions)>>> =
            Arc::new(Mutex::new(vec![]));
        let attached_txs = txs.clone();
        let addr_1 = addr_shorthand(&addr);

        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let kind = msg.kind();
                let targets: Vec<(String, mpsc::Sender<EventFrame>)> = {
                    let txs = attached_txs.lock().await;
                    txs.iter()
                        .filter(|(_, _, subscriptions)| {
                            kind == EventFrameKind::Shutdown || subscriptions.contains(kind)
                        })
                        .map(|(id, t, _)| (id.clone(), t.clone()))
                        .collect()
                };
                for (id, t) in targets {
                    if !t.is_closed() {
                        let send_start = Instant::now();
                        let warn_after = Duration::from_millis(EVENT_BUS_SLOW_SEND_WARN_MS);
                        let blocked_after = Duration::from_millis(EVENT_BUS_BLOCKED_SEND_WARN_MS);

                        match timeout(warn_after, t.send(msg.clone())).await {
                            Ok(Ok(_)) => {}
                            Ok(Err(e)) => {
                                warn!(
                                    "[{}] Failed to send message: {} to component: {} due to error: {}",
                                    addr_1,
                                    msg,
                                    id,
                                    e
                                );
                            }
                            Err(_) => {
                                warn!(
                                    "[{}] Slow event bus delivery: event {} to component {} has been blocked for {} ms",
                                    addr_1,
                                    msg,
                                    id,
                                    send_start.elapsed().as_millis()
                                );

                                match timeout(blocked_after, t.send(msg.clone())).await {
                                    Ok(Ok(_)) => {
                                        warn!(
                                            "[{}] Event bus delivery recovered: event {} to component {} finished after {} ms",
                                            addr_1,
                                            msg,
                                            id,
                                            send_start.elapsed().as_millis()
                                        );
                                    }
                                    Ok(Err(e)) => {
                                        warn!(
                                            "[{}] Failed to send message after blocking: {} to component: {} due to error: {}",
                                            addr_1,
                                            msg,
                                            id,
                                            e
                                        );
                                    }
                                    Err(_) => {
                                        warn!(
                                            "[{}] Event bus appears blocked: event {} to component {} is still waiting after {} ms",
                                            addr_1,
                                            msg,
                                            id,
                                            send_start.elapsed().as_millis()
                                        );
                                        if let Err(e) = t.send(msg.clone()).await {
                                            warn!(
                                                "[{}] Failed to send message after extended blocking: {} to component: {} due to error: {}",
                                                addr_1,
                                                msg,
                                                id,
                                                e
                                            );
                                        } else {
                                            warn!(
                                                "[{}] Event bus delivery finally completed: event {} to component {} after {} ms",
                                                addr_1,
                                                msg,
                                                id,
                                                send_start.elapsed().as_millis()
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
        Self {
            addr,
            tx,
            attached_txs: txs,
        }
    }

    pub async fn attach<T>(&self, attachable: &mut T)
    where
        T: Attachable,
    {
        if let Some(mut rx) = attachable.output() {
            let tx = self.tx.clone();
            tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    match tx.send(msg).await {
                        Ok(_) => (),
                        Err(e) => {
                            error!("Failed to send event: {:?}", e);
                            return;
                        }
                    }
                }
            });
        }

        if let Some(tx) = attachable.input() {
            let mut txs = self.attached_txs.lock().await;
            txs.push((
                attachable.id().to_string(),
                tx.clone(),
                attachable.subscriptions(),
            ));
        }
    }

    pub async fn send(&self, event: EventFrame) {
        if let Err(e) = self.tx.send(event).await {
            error!("An error occurred when sending event, {}", e.to_string());
        }
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new("".to_string())
    }
}

/// A data represent the reason of closing.
#[derive(Debug, Clone)]
pub enum CloseReason {
    Complete,
    #[allow(unused)]
    Fault(Error),
}

#[cfg(test)]
mod tests {

    use crate::{common::{Component, ConsumerPorts, ProducerPorts}, ComponentEnv};

    use super::*;
    use async_trait::async_trait;
    use tokio::time::{sleep, Duration};

    #[derive(Default)]
    struct TestProducerCtx {}

    #[derive(Default)]
    struct TestProducer {}

    #[async_trait]
    impl Component<ProducerPorts, TestProducerCtx> for TestProducer {
        fn name() -> &'static str {
            "Test Producer"
        }

        async fn run(ports: ProducerPorts, _ctx: TestProducerCtx, _env: ComponentEnv) -> CloseReason {
            loop {
                println!("Producer started");
                let event = EventFrame::Sync {
                    new_players: vec![],
                    new_servers: vec![],
                    new_deposits: vec![],
                    transactor_addr: "".into(),
                    access_version: 1,
                };
                if ports.try_send(event.clone()).await.is_ok() {
                    sleep(Duration::from_millis(1)).await;
                } else {
                    break;
                }
            }
            CloseReason::Complete
        }
    }

    struct TestConsumerCtx {
        n: Arc<Mutex<u8>>,
    }

    struct TestConsumer {
        n: Arc<Mutex<u8>>,
    }

    impl TestConsumer {
        pub fn init() -> (Self, TestConsumerCtx) {
            let n = Arc::new(Mutex::new(0));
            (Self { n: n.clone() }, TestConsumerCtx { n })
        }
        pub fn get_n(&self) -> Arc<Mutex<u8>> {
            self.n.clone()
        }
    }

    #[async_trait]
    impl Component<ConsumerPorts, TestConsumerCtx> for TestConsumer {
        fn name() -> &'static str {
            "Test Consumer"
        }

        async fn run(mut ports: ConsumerPorts, ctx: TestConsumerCtx, _env: ComponentEnv) -> CloseReason {
            println!("Consumer started");
            loop {
                match ports.recv().await {
                    Some(event) => {
                        println!("Consumer receive event: {:?}", event);
                        let mut n = ctx.n.lock().await;
                        *n += 1;
                        println!("n = {:?}", n);
                        if *n == 2 {
                            break;
                        }
                    }
                    None => {
                        println!("Consumer input closed!");
                    }
                }
            }
            println!("Consumer quit");
            return CloseReason::Complete;
        }
    }

    // #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    #[tokio::test]
    async fn test_component_produce() {
        let p = TestProducer::default();
        let p_ctx = TestProducerCtx::default();
        let (c, c_ctx) = TestConsumer::init();
        let eb = EventBus::default();

        let mut p_handle = p.start("producer", p_ctx,);
        let mut c_handle = c.start("consumer", c_ctx);

        eb.attach(&mut p_handle).await;
        eb.attach(&mut c_handle).await;

        let n = c.get_n();

        c_handle.wait().await;

        let n = n.lock().await;
        assert_eq!(*n, 2);
    }

    #[derive(Default)]
    struct ShutdownThenSyncProducer {}

    #[async_trait]
    impl Component<ProducerPorts, TestProducerCtx> for ShutdownThenSyncProducer {
        fn name() -> &'static str {
            "ShutdownThenSyncProducer"
        }

        async fn run(ports: ProducerPorts, _ctx: TestProducerCtx, _env: ComponentEnv) -> CloseReason {
            ports.send(EventFrame::Shutdown).await;
            ports.send(EventFrame::Sync {
                new_players: vec![],
                new_servers: vec![],
                new_deposits: vec![],
                transactor_addr: "".into(),
                access_version: 1,
            }).await;
            CloseReason::Complete
        }
    }

    #[tokio::test]
    async fn shutdown_does_not_stop_event_bus() {
        let p = ShutdownThenSyncProducer::default();
        let p_ctx = TestProducerCtx::default();
        let (c, c_ctx) = TestConsumer::init();
        let eb = EventBus::default();

        let mut p_handle = p.start("producer", p_ctx,);
        let mut c_handle = c.start("consumer", c_ctx);

        eb.attach(&mut p_handle).await;
        eb.attach(&mut c_handle).await;

        let n = c.get_n();

        p_handle.wait().await;
        c_handle.wait().await;

        let n = n.lock().await;
        assert_eq!(*n, 2);
    }
}
