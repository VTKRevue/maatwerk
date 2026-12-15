//! The song loader's decode gate (`web/loader.rs`): at most `n` stems decoded or on their way into the engine at
//! once. Single-threaded (the page's event loop); here so that it is tested on the host.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Poll, Waker};

/// A counting gate: [`Gate::enter`] waits for a place, the [`Permit`] gives it back when dropped.
pub struct Gate {
    free: Cell<usize>,
    waiting: RefCell<Vec<Waker>>,
}

impl Gate {
    pub fn new(n: usize) -> Rc<Gate> {
        Rc::new(Gate {
            free: Cell::new(n),
            waiting: RefCell::new(Vec::new()),
        })
    }

    /// Waits for a place. A waiter is woken by every released place and asks again (review fix A1: the loader's
    /// decodes are shared futures, polled again whenever the load is; a released place woke only the oldest waker,
    /// which could belong to a decode that had its place by then, and the load hung).
    pub async fn enter(self: &Rc<Gate>) -> Permit {
        std::future::poll_fn(|cx| {
            if self.free.get() > 0 {
                self.free.set(self.free.get() - 1);
                return Poll::Ready(());
            }
            let mut waiting = self.waiting.borrow_mut();
            if !waiting.iter().any(|w| w.will_wake(cx.waker())) {
                waiting.push(cx.waker().clone());
            }
            Poll::Pending
        })
        .await;
        Permit(Rc::clone(self))
    }
}

/// A place in a [`Gate`], until dropped.
pub struct Permit(Rc<Gate>);

impl Drop for Permit {
    fn drop(&mut self) {
        let g = &self.0;
        g.free.set(g.free.get() + 1);
        let waiting = std::mem::take(&mut *g.waiting.borrow_mut());
        for w in waiting {
            w.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use futures_util::future::try_join_all;
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Wake};

    /// Something outside that happens once (a download, a decode, the worker's envelope).
    #[derive(Default)]
    struct Event {
        set: Cell<bool>,
        waker: RefCell<Option<Waker>>,
    }

    impl Event {
        fn fire(&self) {
            self.set.set(true);
            if let Some(w) = self.waker.borrow_mut().take() {
                w.wake();
            }
        }

        async fn wait(self: Rc<Self>) {
            std::future::poll_fn(|cx| {
                if self.set.get() {
                    Poll::Ready(())
                } else {
                    *self.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await
        }
    }

    struct Flag(AtomicBool);

    impl Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// The loader's shape (`load_song`): per stem a shared decode (download, then a place, then the decode) and a
    /// post that awaits it and the envelope before the place goes, all under one `try_join_all`. With one place and
    /// the first stem's download last (1, 2, 3, 4, 5, 0: the ui review's browser runs), every stem gets its turn.
    #[test]
    fn every_stem_gets_a_place_whatever_order_the_downloads_end_in() {
        for order in [
            [1, 2, 3, 4, 5, 0],
            [0, 1, 2, 3, 4, 5],
            [5, 4, 3, 2, 1, 0],
            [3, 0, 5, 1, 4, 2],
        ] {
            for places in [1, 3] {
                let gate = Gate::new(places);
                let ev = || (0..6).map(|_| Rc::new(Event::default())).collect::<Vec<_>>();
                let (downloaded, decoded, enveloped) = (ev(), ev(), ev());
                let posts = (0..6).map(|i| {
                    let (gate, dl, dec, env) = (
                        Rc::clone(&gate),
                        Rc::clone(&downloaded[i]),
                        Rc::clone(&decoded[i]),
                        Rc::clone(&enveloped[i]),
                    );
                    let decode = async move {
                        dl.wait().await;
                        let permit = gate.enter().await;
                        dec.wait().await;
                        Ok::<_, String>(Rc::new(permit))
                    }
                    .boxed_local()
                    .shared();
                    async move {
                        let permit = decode.await?;
                        env.wait().await;
                        drop(permit);
                        Ok::<_, String>(())
                    }
                });
                let flag = Arc::new(Flag(AtomicBool::new(true)));
                let waker = Waker::from(Arc::clone(&flag));
                let mut load = Box::pin(try_join_all(posts));
                let mut done = false;
                let mut run = || {
                    while flag.0.swap(false, Ordering::SeqCst) {
                        done |= load.as_mut().poll(&mut Context::from_waker(&waker)).is_ready();
                    }
                };
                run();
                for &i in &order {
                    downloaded[i].fire();
                    run();
                }
                // A stem with a place waits for its decode (its waker is there); the decode and the envelope come.
                for _ in 0..6 {
                    let i = (0..6)
                        .find(|&i| !enveloped[i].set.get() && decoded[i].waker.borrow().is_some())
                        .unwrap_or_else(|| {
                            panic!("the load hangs, no stem has a place: order {order:?}, {places} places")
                        });
                    decoded[i].fire();
                    run();
                    enveloped[i].fire();
                    run();
                    assert!(
                        gate.waiting.borrow().len() <= 6,
                        "duplicate wakers: {}",
                        gate.waiting.borrow().len()
                    );
                }
                assert!(done, "the load hangs: order {order:?}, {places} places");
                assert_eq!(gate.free.get(), places);
            }
        }
    }
}
