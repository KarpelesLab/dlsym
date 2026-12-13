//! Exercise the callback guard used by generated wrappers even in the
//! default-feature fullrust jobs, where the generator itself isn't built.

#![cfg(any(unix, target_os = "fullrust"))]

use std::cell::Cell;
use std::ffi::{c_int, c_void};

use dlsym::__private::Callback;
use dlsym::Library;

type Compare = unsafe extern "C" fn(*const c_void, *const c_void) -> c_int;
type Sort = unsafe extern "C" fn(*mut c_void, usize, usize, Option<Compare>);

thread_local! {
    static CALLED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C" fn compare(a: *const c_void, b: *const c_void) -> c_int {
    CALLED.set(true);
    // SAFETY: qsort supplies pointers to initialized elements of our i32 array.
    let a = unsafe { *a.cast::<i32>() };
    // SAFETY: the second pointer is also an initialized array element.
    let b = unsafe { *b.cast::<i32>() };
    a.cmp(&b) as c_int
}

#[test]
fn host_callback_uses_host_thread_locals() {
    // SAFETY: Compare is a C function pointer type.
    let missing = unsafe { Callback::<Compare>::new(None) }.unwrap();
    assert!(missing.get().is_none());
    let library = Library::this().unwrap();
    // SAFETY: qsort is provided by the always-loaded system C library.
    let sort = unsafe { library.get::<Sort>("qsort") }.unwrap();
    for _ in 0..2 {
        CALLED.set(false);
        // SAFETY: compare is a host C function with this signature.
        let guard = unsafe { Callback::<Compare>::new(Some(compare)) }.unwrap();
        #[cfg(not(target_os = "fullrust"))]
        assert!(std::ptr::fn_addr_eq(
            guard.get().unwrap(),
            compare as Compare
        ));
        let mut values = [9i32, 1, 7, -5];
        // SAFETY: qsort uses the comparator only during this call. The guard
        // remains live, and the element count and size describe our array.
        unsafe {
            sort.call((
                values.as_mut_ptr().cast(),
                values.len(),
                size_of::<i32>(),
                guard.get(),
            ))
        };
        assert!(CALLED.get());
        assert_eq!(values, [-5, 1, 7, 9]);
    }
}
