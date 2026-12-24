//! Synchronization helpers shared by every module that owns a mutex —
//! deliberately nowhere re-exported through a domain module: callers reach
//! this file by its own name.

use std::sync::Mutex;

/// Locks the mutex, keeping the poisoned guard's data instead of
/// panicking: a panic in one mutation must not take the whole history
/// (or, for callers outside the store model, any other shared state)
/// down with it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
