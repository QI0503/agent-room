//! 推送的后台（`specs/ios-app/push.md`）：每半秒把到点的推出去。等正文的提示最多 6 秒、Synapse 交来的
//! 攒 10 秒，所以半秒一轮足够；没到点的时候一轮只是看一眼内存，不碰库和网络。
//! 与 HTTP 服务共同存活、共同关闭。只在部署开了推送时运行。

use std::{sync::Arc, time::Duration};

use agent_room_application::push::PushUseCases;
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{MissedTickBehavior, interval},
};

const INTERVAL: Duration = Duration::from_millis(500);

pub(crate) struct PushDeliveryWorker {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl PushDeliveryWorker {
    pub(crate) fn start(push: Arc<dyn PushUseCases>) -> Self {
        Self::start_every(push, INTERVAL)
    }

    fn start_every(push: Arc<dyn PushUseCases>, period: Duration) -> Self {
        let (stop, stop_requested) = oneshot::channel();
        let task = tokio::spawn(run_worker(push, period, stop_requested));
        Self {
            stop: Some(stop),
            task,
        }
    }

    pub(crate) async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Err(error) = self.task.await {
            tracing::error!(
                code = "push.delivery_join_failed",
                cancelled = error.is_cancelled(),
                panic = error.is_panic(),
                "推送的后台异常结束"
            );
        }
    }
}

async fn run_worker(
    push: Arc<dyn PushUseCases>,
    period: Duration,
    mut stop_requested: oneshot::Receiver<()>,
) {
    let mut ticks = interval(period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticks.tick() => {
                let round = push.flush_due().await;
                if round != agent_room_application::push::PushRound::default() {
                    // 只记几条，不记房间、名字、令牌。
                    tracing::debug!(
                        delivered = round.delivered,
                        skipped = round.skipped,
                        failed = round.failed,
                        unregistered = round.unregistered,
                        "推了一轮"
                    );
                }
            }
            _ = &mut stop_requested => break,
        }
    }
    tracing::info!("推送的后台已停止");
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use agent_room_application::{
        ports::PortFuture,
        push::{
            ForgetPushDevice, GatewayNotification, PushHintAccepted, PushHintRequest, PushResult,
            PushRound, PushTextsRequest, RegisterPushDevice,
        },
    };
    use agent_room_domain::ids::PushDeviceId;

    use super::*;

    #[derive(Default)]
    struct CountingPush(AtomicUsize);

    impl PushUseCases for CountingPush {
        fn available(&self) -> bool {
            true
        }
        fn register_device(
            &self,
            _request: RegisterPushDevice,
        ) -> PortFuture<'_, PushResult<PushDeviceId>> {
            unreachable!()
        }
        fn forget_device(&self, _request: ForgetPushDevice) -> PortFuture<'_, PushResult<()>> {
            unreachable!()
        }
        fn hint(&self, _request: PushHintRequest) -> PortFuture<'_, PushResult<PushHintAccepted>> {
            unreachable!()
        }
        fn attach_texts(&self, _request: PushTextsRequest) -> PortFuture<'_, PushResult<()>> {
            unreachable!()
        }
        fn announce(
            &self,
            _request: PushHintRequest,
            _text: Option<String>,
        ) -> PortFuture<'_, PushResult<()>> {
            unreachable!()
        }
        fn gateway_notify(
            &self,
            _notification: GatewayNotification,
        ) -> PortFuture<'_, Vec<String>> {
            unreachable!()
        }
        fn flush_due(&self) -> PortFuture<'_, PushRound> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                PushRound {
                    delivered: 1,
                    ..PushRound::default()
                }
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn 每半秒推一轮_关的时候停下() {
        let push = Arc::new(CountingPush::default());
        let worker = PushDeliveryWorker::start(push.clone());
        tokio::time::sleep(Duration::from_millis(1_250)).await;
        worker.shutdown().await;
        let rounds = push.0.load(Ordering::SeqCst);
        assert!((2..=4).contains(&rounds), "{rounds}");
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(push.0.load(Ordering::SeqCst), rounds);
    }
}
