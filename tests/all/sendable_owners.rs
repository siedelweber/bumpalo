#![cfg(feature = "boxed")]
#![forbid(unsafe_code)]

use bumpalo::{boxed::Box, unsize_box, Bump};

trait View {
    fn value(&self) -> u64;
}

#[test]
fn send_frame_keeps_erased_parent_borrow_across_poll_transfer() {
    use std::future::{poll_fn, Future};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Waker};

    struct SharedParent<'a> {
        value: &'a u64,
        drops: &'a AtomicUsize,
    }
    impl View for SharedParent<'_> {
        fn value(&self) -> u64 {
            *self.value
        }
    }
    impl Drop for SharedParent<'_> {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    struct OtherParent<'a> {
        text: &'a str,
        drops: &'a AtomicUsize,
    }
    impl View for OtherParent<'_> {
        fn value(&self) -> u64 {
            self.text.len() as u64
        }
    }
    impl Drop for OtherParent<'_> {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn assert_send<T: Send>(_: &T) {}

    let mut bump = Bump::new();
    let handle = bump.exclusive();
    let value = 53_u64;
    let text = String::from("four");
    let drops = AtomicUsize::new(0);
    let frame = async move {
        let owner = handle
            .try_box_owned(SharedParent {
                value: &value,
                drops: &drops,
            })
            .ok()
            .unwrap();
        let owner: Box<'_, dyn View + Send + Sync + '_> =
            unsize_box!(owner => dyn View + Send + Sync + '_);
        let other_owner = handle
            .try_box_owned(OtherParent {
                text: &text,
                drops: &drops,
            })
            .ok()
            .unwrap();
        let other_owner: Box<'_, dyn View + Send + Sync + '_> =
            unsize_box!(other_owner => dyn View + Send + Sync + '_);
        let parent: &(dyn View + Send + Sync) = &*owner;
        let other_parent: &(dyn View + Send + Sync) = &*other_owner;
        let mut remaining = 2;
        let mut child: std::pin::Pin<std::boxed::Box<dyn Future<Output = u64> + Send + '_>> =
            std::boxed::Box::pin(async {
                poll_fn(|_| {
                    if remaining == 0 {
                        Poll::Ready(())
                    } else {
                        remaining -= 1;
                        Poll::Pending
                    }
                })
                .await;
                parent.value()
            });
        {
            let mut cx = Context::from_waker(Waker::noop());
            assert!(child.as_mut().poll(&mut cx).is_pending());
        }
        let other_child = async { other_parent.value() };
        assert_eq!(other_child.await, 4);
        let result = child.await;
        drop(other_owner);
        drop(owner);
        assert_eq!(result, 53);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    };
    assert_send(&frame);
    let future = std::boxed::Box::pin(frame);
    std::thread::scope(|scope| {
        let future = scope
            .spawn(move || {
                let mut future = future;
                let mut cx = Context::from_waker(Waker::noop());
                assert!(future.as_mut().poll(&mut cx).is_pending());
                future
            })
            .join()
            .unwrap();
        scope
            .spawn(move || {
                let mut future = future;
                let mut cx = Context::from_waker(Waker::noop());
                assert!(future.as_mut().poll(&mut cx).is_ready());
            })
            .join()
            .unwrap();
    });
}

#[test]
fn erased_owner_without_unpin_cannot_be_pinned() {
    use std::pin::Pin;

    trait AmbiguousIfPinnable<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousIfPinnable<()> for T {}
    impl<T: ?Sized + Into<Pin<Box<'static, dyn View>>>> AmbiguousIfPinnable<u8> for T {}

    // Compiles only while `Box<dyn View>` cannot become `Pin<Box<dyn View>>`;
    // an applicable second impl would make `_` ambiguous.
    <Box<'static, dyn View> as AmbiguousIfPinnable<_>>::check();
}
