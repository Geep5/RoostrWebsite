//! The linked static library (`build.rs`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::{ABI_VERSION, EngineError};

unsafe extern "C" {
    fn core_abi_version() -> u32;
    fn core_init();
    fn core_reserve(length: u32) -> *mut c_void;
    fn core_execute() -> u32;
    fn core_response_pointer() -> *const c_void;
    fn core_response_length() -> u32;
    fn core_reset(reset_all: u32);
}

/// Serialises every call: the engine's buffers and caches are process-global.
static LOCK: Mutex<()> = Mutex::new(());
/// The linked ABI version, read once right after `core_init`.
static LINKED_ABI: LazyLock<u32> = LazyLock::new(|| {
    let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: runs exactly once, before any other export, under the lock.
    unsafe {
        core_init();
        core_abi_version()
    }
});
/// Bumped when the engine dropped its persistent state.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub(crate) struct Host;

impl Host {
    pub(crate) fn get() -> Result<Host, EngineError> {
        let abi = *LINKED_ABI;
        if abi != ABI_VERSION {
            return Err(EngineError::AbiMismatch(abi));
        }
        Ok(Host)
    }

    pub(crate) fn generation(&self) -> u64 {
        GENERATION.load(Ordering::Acquire)
    }

    pub(crate) fn reset_all(&self) {
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the engine is initialised (`Host::get`) and no call is in flight.
        unsafe { core_reset(1) };
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }

    /// One single-flight request. `decode` reads the response in place,
    /// before the reset invalidates it. A runtime fault resets the whole
    /// engine and bumps the generation.
    pub(crate) fn execute<R>(
        &self,
        request: &[u8],
        decode: impl FnOnce(&[u8]) -> Result<R, EngineError>,
    ) -> Result<R, EngineError> {
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: the length is bounded by REQUEST_LIMIT (checked by the caller,
        // so it fits u32); the engine owns the reserved buffer until
        // `core_reset`, and the response slice is dropped before it.
        let result = unsafe {
            let pointer = core_reserve(request.len() as u32);
            if pointer.is_null() {
                Err(EngineError::Runtime(
                    "engine refused the request reservation".into(),
                ))
            } else {
                std::ptr::copy_nonoverlapping(
                    request.as_ptr(),
                    pointer.cast::<u8>(),
                    request.len(),
                );
                if core_execute() != 0 {
                    Err(EngineError::Runtime(
                        "engine rejected the request state".into(),
                    ))
                } else {
                    let output = core_response_pointer().cast::<u8>();
                    let length = core_response_length() as usize;
                    if output.is_null() || length == 0 {
                        Err(EngineError::Runtime(
                            "invalid engine response bounds".into(),
                        ))
                    } else {
                        decode(std::slice::from_raw_parts(output, length))
                    }
                }
            }
        };
        let fault = matches!(result, Err(EngineError::Runtime(_)));
        // SAFETY: as above; the response slice is no longer borrowed.
        unsafe { core_reset(u32::from(fault)) };
        if fault {
            GENERATION.fetch_add(1, Ordering::AcqRel);
        }
        result
    }
}
