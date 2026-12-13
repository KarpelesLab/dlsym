//! End-to-end checks for host callbacks passed to a foreign C library.

mod bindings;

use bindings::Callbacks;
use dlsym::Bindings;
use std::cell::Cell;

thread_local! {
    static LAST: Cell<i32> = const { Cell::new(0) };
}

unsafe extern "C" fn double(value: i32) -> i32 {
    value.wrapping_mul(2)
}

unsafe extern "C" fn increment(value: i32) -> i32 {
    value.wrapping_add(1)
}

unsafe extern "C" fn record(value: i32) {
    LAST.set(value);
}

fn main() -> dlsym::Result<()> {
    let path = std::env::args().nth(1).unwrap();
    // SAFETY: the fixture matches the generated signatures, accepts null
    // callbacks and completes every invocation before returning.
    unsafe {
        let lib = Callbacks::open(path)?;
        assert_eq!(lib.apply(None, None, 3), 3);
        assert_eq!(lib.apply_rs(Some(double), Some(increment), 5)?, Ok(11));
        assert_eq!(lib.apply_rs(None, Some(double), -2)?, Err(-4));
        assert_eq!(lib.apply_rs(None, None, 8)?, Ok(8));
        assert_eq!(lib.missing_call_rs(Some(double))?, None);
        assert_eq!(lib.notify_rs(Some(record))?, Some(()));
        assert_eq!(LAST.get(), 21);
        assert!(lib.entry_new_owned(None)?.is_none());
        let entry = lib.entry_new_owned(Some(increment))?.unwrap();
        assert_eq!(entry.map(Some(double))?, 22);
        assert_eq!(entry.map(None)?, 11);
    }
    println!("callbacks ok");
    Ok(())
}
