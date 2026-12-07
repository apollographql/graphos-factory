//! Answers one run asks for more than once. Lint's rules each read the
//! schema and the source document on their own, so the same blanked SDL, the
//! same type body and the same built inventory were computed again for every
//! rule that wanted them. Inside [`scoped`] each cache keeps what it has
//! computed until the outermost scope ends; outside it every cache is off and
//! each reader computes from scratch, as it always did.
//!
//! A cache keys an answer by the input itself (the text, the document, its
//! keys' order included), never by a path or a pointer, so an input that
//! changes mid-run is a different entry and every answer is the one the
//! uncached reader would give. Each
//! cache bounds its own size. The caches are per thread.

use std::any::Any;
use std::cell::RefCell;
use std::marker::PhantomData;

thread_local! {
    static SLOTS: RefCell<Option<Vec<Box<dyn Any>>>> = const { RefCell::new(None) };
}

/// Run `f` with the caches on. A nested call shares the outer scope; the
/// outermost drops every cache on the way out, a panic included.
pub fn scoped<R>(f: impl FnOnce() -> R) -> R {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            SLOTS.with(|s| *s.borrow_mut() = None);
        }
    }
    let outermost = SLOTS.with(|s| {
        let mut s = s.borrow_mut();
        s.is_none() && {
            *s = Some(Vec::new());
            true
        }
    });
    // `then`, not `then_some`: an `Off` built for a nested scope and
    // dropped at once would end the outer scope's caches.
    let _off = outermost.then(|| Off);
    f()
}

/// `f` on this run's cache of type `T` (made empty on first use); `None`
/// outside [`scoped`]. `f` must not call `with` itself: compute a missing
/// answer outside it, then store it with a second call.
pub(crate) fn with<T: Default + 'static, R>(f: impl FnOnce(&mut T) -> R) -> Option<R> {
    SLOTS.with(|s| {
        let mut s = s.borrow_mut();
        let slots = s.as_mut()?;
        let at = match slots.iter().position(|b| b.is::<T>()) {
            Some(at) => at,
            None => {
                slots.push(Box::new(T::default()));
                slots.len() - 1
            }
        };
        Some(f(slots[at].downcast_mut::<T>().unwrap()))
    })
}

/// Whether a scope is open: a caller with nothing cheap to key by can skip
/// building the key.
pub(crate) fn active() -> bool {
    SLOTS.with(|s| s.borrow().is_some())
}

/// One memo's entries, least recently used first. `M` names the memo, so
/// two memos with the same key and value types are two caches.
struct Memo<M, K, V> {
    entries: Vec<(K, V)>,
    of: PhantomData<M>,
}

impl<M, K, V> Default for Memo<M, K, V> {
    fn default() -> Self {
        Memo {
            entries: Vec::new(),
            of: PhantomData,
        }
    }
}

/// `compute()`, or, inside [`scoped`], the answer the memo `M` holds for
/// the entry `is_key` picks out. A new answer is stored under `key()` (made
/// only then), evicting the least recently used of `cap`. Outside a scope
/// this is `compute()`.
pub(crate) fn memoized<M: 'static, K: 'static, V: Clone + 'static>(
    cap: usize,
    is_key: impl Fn(&K) -> bool,
    key: impl FnOnce() -> K,
    compute: impl FnOnce() -> V,
) -> V {
    let hit = with(|m: &mut Memo<M, K, V>| {
        let at = m.entries.iter().rposition(|(k, _)| is_key(k))?;
        let entry = m.entries.remove(at);
        let v = entry.1.clone();
        m.entries.push(entry);
        Some(v)
    })
    .flatten();
    if let Some(v) = hit {
        return v;
    }
    let v = compute();
    with(|m: &mut Memo<M, K, V>| {
        if m.entries.len() >= cap {
            m.entries.remove(0);
        }
        m.entries.push((key(), v.clone()));
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Count(usize);

    #[test]
    fn a_cache_lives_for_the_outermost_scope_only() {
        assert!(
            with::<Count, _>(|c| c.0 += 1).is_none(),
            "off outside a scope"
        );
        scoped(|| {
            with::<Count, _>(|c| c.0 += 1);
            scoped(|| with::<Count, _>(|c| c.0 += 1));
            assert_eq!(
                with::<Count, _>(|c| c.0),
                Some(2),
                "a nested scope shares it"
            );
        });
        assert!(!active());
        scoped(|| assert_eq!(with::<Count, _>(|c| c.0), Some(0), "a new run starts empty"));
    }

    #[test]
    fn a_memo_answers_each_key_once_and_evicts_the_least_recently_used() {
        struct Squares;
        let calls = std::cell::Cell::new(0);
        let square = |n: u32| {
            memoized::<Squares, u32, u32>(
                2,
                |k| *k == n,
                || n,
                || {
                    calls.set(calls.get() + 1);
                    n * n
                },
            )
        };
        assert_eq!(square(3), 9);
        assert_eq!(calls.get(), 1, "outside a scope every call computes");
        scoped(|| {
            calls.set(0);
            assert_eq!((square(2), square(3), square(2)), (4, 9, 4));
            assert_eq!(calls.get(), 2);
            square(4); // evicts 3, the least recently used
            square(2);
            assert_eq!(calls.get(), 3);
            square(3);
            assert_eq!(calls.get(), 4);
        });
    }

    #[test]
    fn a_panic_inside_the_scope_still_drops_the_caches() {
        let _ = std::panic::catch_unwind(|| {
            scoped(|| {
                with::<Count, _>(|c| c.0 += 1);
                panic!("rule failed");
            })
        });
        assert!(!active());
    }
}
