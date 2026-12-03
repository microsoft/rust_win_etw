//! Enables Rust apps to report events using Event Tracing for Windows.
//!
//! See [About Event Tracing](https://docs.microsoft.com/en-us/windows/win32/etw/about-event-tracing).

#![deny(missing_docs)]
#![cfg_attr(all(not(test), not(feature = "std")), no_std)]
#![cfg_attr(not(windows), allow(unused))]

extern crate alloc;

/// Moves `value` into a new heap allocation, returning `None` instead of
/// aborting if the allocation fails.
///
/// This is `Box::try_new` without the unstable `allocator_api`. It avoids
/// `Box::new` so that it stays available when `alloc` is built with
/// `no_global_oom_handling`.
pub(crate) fn try_box<T>(value: T) -> Option<alloc::boxed::Box<T>> {
    let layout = core::alloc::Layout::new::<T>();
    let ptr = if layout.size() == 0 {
        core::ptr::NonNull::<T>::dangling()
    } else {
        // SAFETY: `layout` has a non-zero size.
        core::ptr::NonNull::new(unsafe { alloc::alloc::alloc(layout) }.cast::<T>())?
    };
    // SAFETY: `ptr` is valid for writes of `T` and was allocated by the global
    // allocator with `T`'s layout (or is dangling for a zero-sized `T`), which is
    // what `Box::from_raw` requires.
    unsafe {
        ptr.as_ptr().write(value);
        Some(alloc::boxed::Box::from_raw(ptr.as_ptr()))
    }
}

#[cfg(all(target_os = "windows", feature = "windows_drivers"))]
mod driver_provider;
mod guid;
mod provider;

pub mod types;

#[doc(inline)]
pub use guid::GUID;

#[doc(inline)]
pub use provider::*;

// With `windows_drivers`, the activity ID functions use the kernel-mode routines instead of the
// user-mode ones in `provider`.
#[cfg(all(target_os = "windows", feature = "windows_drivers"))]
#[doc(inline)]
pub use driver_provider::{
    get_current_thread_activity_id, new_activity_id, with_activity, EtwDriverProvider,
};

#[doc(hidden)]
pub use types::*;

#[doc(inline)]
pub use types::{SocketAddrV4, SocketAddrV6, FILETIME};

#[doc(hidden)]
pub use win_etw_metadata as metadata;

mod data_descriptor;

#[doc(inline)]
pub use data_descriptor::EventDataDescriptor;

/// Errors returned by `win_etw_provider` functions.
///
/// When compiling for non-Windows platforms, this Error type becomes an uninhabited type.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Error {
    /// A Windows (Win32) error code.
    #[cfg(target_os = "windows")]
    WindowsError(u32),

    /// A memory allocation failed.
    AllocError,

    /// The operation is not supported on this platform.
    ///
    /// Most operations defined in this crate do nothing on non-Windows platforms. Those operations
    /// that return information, such as the `new_activity_id()` function, use this error value.
    NotSupported,
}

/// Allows an application to override the parameters for an event. The first parameter of each
/// generated event method is `options: Option<&EventOptions>`.
#[derive(Default)]
pub struct EventOptions {
    /// Overrides the level of the event, if present. Each event method has a default, which can be
    /// specified using (for example) `#[event(level = "warn")]`. If the event declaration does not
    /// specify a level, then the level will be `Level::VERBOSE`.
    pub level: Option<win_etw_metadata::Level>,

    /// Specifies the activity ID of this event.
    pub activity_id: Option<guid::GUID>,

    /// Specifies a related activity ID for this event. This enables an application to indicate
    /// that two sets of events are related, by associating the activity IDs of the two sets.
    /// This is sometimes known as _event correlation_.
    pub related_activity_id: Option<guid::GUID>,
}

pub use win_etw_metadata::Level;
