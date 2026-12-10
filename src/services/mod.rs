//! Long-lived functionality, one folder per service.
//!
//! A service owns its state and hardware, is driven by its own Embassy task and is reached
//! only through its `Copy` handle. Pure logic stays target independent so it is host-tested.
//! The `clock` has no task: it only keeps state that other services set and read.

pub mod clock;
pub mod esphome;
pub mod hmi;
pub mod improv;
pub mod rf;
pub mod settings;
pub mod wifi;

#[cfg(target_arch = "riscv32")]
pub(crate) use primitives::{Call, Ready};

/// What a service's `Resources` embed to talk to the other services. They are built on
/// Embassy's synchronization, so they exist on the firmware only.
#[cfg(target_arch = "riscv32")]
mod primitives {
    use embassy_sync::{
        blocking_mutex::raw::CriticalSectionRawMutex as Raw, channel::Channel, mutex::Mutex,
        signal::Signal, watch::Watch,
    };

    /// A typed request with a reply, for a service that answers one caller at a time.
    ///
    /// Allocate it inside the service's `Resources`. Callers take turns, so the single `reply`
    /// always belongs to the caller that is waiting for it.
    pub(crate) struct Call<Request, Reply> {
        requests: Channel<Raw, Request, 1>,
        turn: Mutex<Raw, ()>,
        reply: Signal<Raw, Reply>,
    }

    impl<Request, Reply> Call<Request, Reply> {
        pub(crate) const fn new() -> Self {
            Self {
                requests: Channel::new(),
                turn: Mutex::new(()),
                reply: Signal::new(),
            }
        }

        /// Sends the request and waits for the service's reply.
        pub(crate) async fn call(&self, request: Request) -> Reply {
            let _turn = self.turn.lock().await;
            // A caller that was cancelled while waiting may have left its reply behind.
            self.reply.reset();
            self.requests.send(request).await;
            self.reply.wait().await
        }

        /// The service's next request.
        pub(crate) async fn next(&self) -> Request {
            self.requests.receive().await
        }

        /// The service's answer to the request it took last.
        pub(crate) fn reply(&self, reply: Reply) {
            self.reply.signal(reply);
        }
    }

    /// Services that may wait for the same service to become ready at the same time.
    const RECEIVERS: usize = 8;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Readiness {
        Starting,
        Ready,
    }

    /// The readiness of one service, observable by everyone that depends on it. Allocate it
    /// inside the service's `Resources`.
    pub(crate) struct Ready(Watch<Raw, Readiness, RECEIVERS>);

    impl Ready {
        pub(crate) const fn new() -> Self {
            Self(Watch::new_with(Readiness::Starting))
        }

        /// The service calls this once its hardware and state are initialized.
        pub(crate) fn publish(&self) {
            self.0.sender().send(Readiness::Ready);
        }

        /// Waits until the service is ready; returns at once if it already is.
        pub(crate) async fn wait(&self) {
            if self.0.try_get() == Some(Readiness::Ready) {
                return;
            }
            self.0
                .receiver()
                .expect("more services await readiness than the Watch has receivers")
                .get_and(|state| *state == Readiness::Ready)
                .await;
        }
    }
}
