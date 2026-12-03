use crate::guid::GUID;
use crate::Level;
use crate::{Error, EventDataDescriptor};
use alloc::boxed::Box;
use core::convert::TryFrom;
use core::pin::Pin;
use core::ptr::null;
use core::sync::atomic::{AtomicU8, Ordering::SeqCst};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Diagnostics::Etw::{EventProviderSetTraits, REGHANDLE};

#[cfg(target_os = "windows")]
use win_support::*;

/// Generates a new activity ID.
///
/// This function is only implemented on Windows. On other platforms, it will always return `Err`.
#[cfg(not(all(target_os = "windows", feature = "windows_drivers")))]
pub fn new_activity_id() -> Result<GUID, Error> {
    #[cfg(target_os = "windows")]
    {
        win_support::new_activity_id()
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::NotSupported)
    }
}

/// Gets the current activity ID.
///
/// This function is only implemented on Windows. On other platforms, it will always return `Err`.
#[cfg(not(all(target_os = "windows", feature = "windows_drivers")))]
pub fn get_current_thread_activity_id() -> Result<GUID, Error> {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            let mut guid: windows_sys::core::GUID = core::mem::zeroed();
            let error = EventActivityIdControl(EVENT_ACTIVITY_CTRL_GET_ID, &mut guid);
            if error == 0 {
                Ok(guid.into())
            } else {
                Err(Error::WindowsError(error))
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err(Error::NotSupported)
    }
}

/// Describes the functions needed for an event provider backend. This is an implementation
/// detail, and should not be used directly by applications.
pub trait Provider {
    /// Writes one event.
    fn write(
        &self,
        options: Option<&crate::EventOptions>,
        descriptor: &EventDescriptor,
        data: &[EventDataDescriptor<'_>],
    );

    /// Checks whether the event provider is enabled.
    fn is_enabled(&self, level: u8, keyword: u64) -> bool;

    /// Checks whether a specific event is enabled.
    fn is_event_enabled(&self, event_descriptor: &EventDescriptor) -> bool;
}

/// Implements `Provider` by discarding all events.
pub struct NullProvider;

impl Provider for NullProvider {
    fn write(
        &self,
        _options: Option<&crate::EventOptions>,
        _descriptor: &EventDescriptor,
        _data: &[EventDataDescriptor<'_>],
    ) {
    }

    fn is_enabled(&self, _level: u8, _keyword: u64) -> bool {
        false
    }
    fn is_event_enabled(&self, _event_descriptor: &EventDescriptor) -> bool {
        false
    }
}

impl<T: Provider> Provider for Option<T> {
    fn write(
        &self,
        options: Option<&crate::EventOptions>,
        descriptor: &EventDescriptor,
        data: &[EventDataDescriptor<'_>],
    ) {
        if let Some(p) = self {
            p.write(options, descriptor, data);
        }
    }

    fn is_enabled(&self, level: u8, keyword: u64) -> bool {
        match self {
            Some(p) => p.is_enabled(level, keyword),
            None => false,
        }
    }
    fn is_event_enabled(&self, event_descriptor: &EventDescriptor) -> bool {
        match self {
            Some(p) => p.is_event_enabled(event_descriptor),
            None => false,
        }
    }
}

/// Implements `Provider` by registering with ETW.
pub struct EtwProvider {
    #[cfg(target_os = "windows")]
    handle: REGHANDLE,

    #[cfg(target_os = "windows")]
    // #[allow(dead_code)] // Needed for lifetime control
    stable: Pin<Box<StableProviderData>>,
}

impl Provider for EtwProvider {
    #[inline(always)]
    fn write(
        &self,
        options: Option<&crate::EventOptions>,
        descriptor: &EventDescriptor,
        data: &[EventDataDescriptor<'_>],
    ) {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                let mut activity_id_ptr = null();
                let mut related_activity_id_ptr = null();

                let mut event_descriptor = EVENT_DESCRIPTOR {
                    Id: descriptor.id,
                    Version: descriptor.version,
                    Channel: descriptor.channel,
                    Level: descriptor.level.0,
                    Opcode: descriptor.opcode,
                    Task: descriptor.task,
                    Keyword: descriptor.keyword,
                };

                if let Some(options) = options {
                    if let Some(id) = options.activity_id.as_ref() {
                        activity_id_ptr = id as *const GUID as *const windows_sys::core::GUID;
                    }
                    if let Some(id) = options.related_activity_id.as_ref() {
                        related_activity_id_ptr =
                            id as *const GUID as *const windows_sys::core::GUID;
                    }
                    if let Some(level) = options.level {
                        event_descriptor.Level = level.0;
                    }
                }

                let error = EventWriteEx(
                    self.handle,
                    &event_descriptor,
                    0, // filter
                    0, // flags
                    activity_id_ptr,
                    related_activity_id_ptr,
                    data.len() as u32,
                    data.as_ptr() as *const EVENT_DATA_DESCRIPTOR,
                );
                if error != 0 {
                    write_failed(error)
                }
            }
        }
    }

    // write_ex
    // write_transfer

    fn is_enabled(&self, level: u8, keyword: u64) -> bool {
        #[cfg(target_os = "windows")]
        {
            unsafe { EventProviderEnabled(self.handle, level, keyword) }
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn is_event_enabled(&self, event_descriptor: &EventDescriptor) -> bool {
        #[cfg(target_os = "windows")]
        {
            if false {
                unsafe {
                    EventEnabled(
                        self.handle,
                        event_descriptor as *const _ as *const EVENT_DESCRIPTOR,
                    )
                }
            } else {
                let max_level = self.stable.as_ref().max_level.load(SeqCst);
                event_descriptor.level.0 <= max_level
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }
}

#[inline(never)]
fn write_failed(_error: u32) {
    #[cfg(feature = "dev")]
    {
        eprintln!("EventWrite failed: {}", _error);
    }
}

#[cfg(target_os = "windows")]
mod win_support {
    pub use windows_sys::Win32::System::Diagnostics::Etw::{
        EventEnabled, EventProviderEnabled, EventRegister, EventSetInformation, EventUnregister,
        EventWriteEx, ENABLECALLBACK_ENABLED_STATE, EVENT_CONTROL_CODE_CAPTURE_STATE,
        EVENT_CONTROL_CODE_DISABLE_PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
        EVENT_DATA_DESCRIPTOR, EVENT_DESCRIPTOR, EVENT_FILTER_DESCRIPTOR,
    };
    #[cfg(not(feature = "windows_drivers"))]
    pub use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Diagnostics::Etw::{
            EventActivityIdControl, EVENT_ACTIVITY_CTRL_CREATE_ID,
            EVENT_ACTIVITY_CTRL_CREATE_SET_ID, EVENT_ACTIVITY_CTRL_GET_ID,
            EVENT_ACTIVITY_CTRL_SET_ID,
        },
    };

    use super::*;

    /// This data is stored in a Box, so that it has a stable address.
    /// It is used to coordinate with ETW; ETW runs callbacks that need a stable pointer.
    /// See `EventRegister` and the "enable callback".
    pub(crate) struct StableProviderData {
        pub(crate) max_level: AtomicU8,
    }

    /// See [PENABLECALLBACK](https://docs.microsoft.com/en-us/windows/win32/api/evntprov/nc-evntprov-penablecallback).
    #[allow(non_snake_case)]
    pub(crate) unsafe extern "system" fn enable_callback(
        _source_id: *const windows_sys::core::GUID,
        is_enabled_code: ENABLECALLBACK_ENABLED_STATE,
        level: u8,
        _match_any_keyword: u64,
        _match_all_keyword: u64,
        _filter_data: *const EVENT_FILTER_DESCRIPTOR,
        context: *mut core::ffi::c_void,
    ) {
        // This should never happen.
        if context.is_null() {
            return;
        }
        let stable_data: &StableProviderData = &*(context as *const _ as *const StableProviderData);

        let _source_id: GUID = if _source_id.is_null() {
            GUID::default()
        } else {
            (*(_source_id as *const GUID)).clone()
        };
        #[cfg(feature = "dev")]
        {
            eprintln!(
                "enable_callback: source_id {} is_enabled {}, level {}, any {:#x} all {:#x} filter? {:?}",
                _source_id, is_enabled_code, level, _match_any_keyword, _match_all_keyword,
                !_filter_data.is_null()
            );
        }

        match is_enabled_code {
            EVENT_CONTROL_CODE_ENABLE_PROVIDER => {
                #[cfg(feature = "dev")]
                {
                    eprintln!("ETW is ENABLING this provider.  setting level: {}", level);
                }
                stable_data.max_level.store(level, SeqCst);
            }
            EVENT_CONTROL_CODE_DISABLE_PROVIDER => {
                #[cfg(feature = "dev")]
                {
                    eprintln!("ETW is DISABLING this provider.  setting level: {}", level);
                }
                stable_data.max_level.store(level, SeqCst);
            }
            EVENT_CONTROL_CODE_CAPTURE_STATE => {
                // ETW is requesting that the provider log its state information. The meaning of this
                // is provider-dependent. Currently, this functionality is not exposed to Rust apps.
                #[cfg(feature = "dev")]
                {
                    eprintln!("EVENT_CONTROL_CODE_CAPTURE_STATE");
                }
            }
            _ => {
                // The control code is unrecognized.
                #[cfg(feature = "dev")]
                {
                    eprintln!(
                        "enable_callback: control code {} is not recognized",
                        is_enabled_code
                    );
                }
            }
        }
    }

    #[cfg(not(all(target_os = "windows", feature = "windows_drivers")))]
    pub fn new_activity_id() -> Result<GUID, Error> {
        unsafe {
            let mut guid: windows_sys::core::GUID = core::mem::zeroed();
            let error = EventActivityIdControl(EVENT_ACTIVITY_CTRL_CREATE_ID, &mut guid);
            if error == 0 {
                Ok(guid.into())
            } else {
                Err(Error::WindowsError(error))
            }
        }
    }
}

impl EtwProvider {
    /// Registers an event provider with ETW.
    ///
    /// The implementation uses `[EventWriteEx](https://docs.microsoft.com/en-us/windows/win32/api/evntprov/nf-evntprov-eventwriteex)`.
    pub fn new(provider_id: &GUID) -> Result<EtwProvider, Error> {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                let mut stable = Box::into_pin(
                    crate::try_box(StableProviderData {
                        max_level: AtomicU8::new(0),
                    })
                    .ok_or(Error::AllocError)?,
                );
                let mut handle: REGHANDLE = 0;
                let stable_ptr: &mut StableProviderData = &mut stable;
                let error = EventRegister(
                    provider_id as *const _ as *const windows_sys::core::GUID,
                    Some(enable_callback),
                    stable_ptr as *mut StableProviderData as *mut core::ffi::c_void,
                    &mut handle,
                );
                if error != 0 {
                    Err(Error::WindowsError(error))
                } else {
                    Ok(EtwProvider { handle, stable })
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(EtwProvider {})
        }
    }

    /// See TraceLoggingRegisterEx in traceloggingprovider.h.
    /// This registers provider metadata.
    pub fn register_provider_metadata(&mut self, provider_metadata: &[u8]) -> Result<(), Error> {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                let error = EventSetInformation(
                    self.handle,
                    EventProviderSetTraits,
                    provider_metadata.as_ptr() as *const core::ffi::c_void,
                    u32::try_from(provider_metadata.len()).unwrap(),
                );
                if error != 0 {
                    Err(Error::WindowsError(error))
                } else {
                    #[cfg(feature = "dev")]
                    {
                        eprintln!("register_provider_metadata: succeeded");
                    }
                    Ok(())
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(())
        }
    }

    /// Registers provider traits for a provider.
    ///
    /// ETW providers should not call this function directly. It is automatically
    /// called by the provider code that is generated by `win_etw_macros`.
    ///
    /// See [Provider Traits](https://docs.microsoft.com/en-us/windows/win32/etw/provider-traits).
    pub fn set_provider_traits(&mut self, provider_traits: &[u8]) -> Result<(), Error> {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                let error = EventSetInformation(
                    self.handle,
                    EventProviderSetTraits,
                    provider_traits.as_ptr() as *const core::ffi::c_void,
                    u32::try_from(provider_traits.len()).unwrap(),
                );
                if error != 0 {
                    #[cfg(feature = "dev")]
                    {
                        eprintln!("EventSetInformation failed for provider traits");
                    }
                    return Err(Error::WindowsError(error));
                }
            }
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            Ok(())
        }
    }
}

impl Drop for EtwProvider {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                EventUnregister(self.handle);
            }
        }
    }
}

unsafe impl Send for EtwProvider {}
unsafe impl Sync for EtwProvider {}

/// Describes parameters for an event. This is an implementation detail, and should not be directly
/// used by applications.
#[repr(C)]
#[allow(missing_docs)]
pub struct EventDescriptor {
    pub id: u16,
    pub version: u8,
    pub channel: u8,
    pub level: Level,
    pub opcode: u8,
    pub task: u16,
    pub keyword: u64,
}

/// Allows an application to enter a nested activity scope. This creates a new activity ID,
/// sets this activity ID as the current activity ID of the current thread, and then runs the
/// provided function. After the function finishes, it restores the activity ID of the calling
/// thread (even if a panic occurs).
///
/// See `[EventActivityIdControl](https://docs.microsoft.com/en-us/windows/win32/api/evntprov/nf-evntprov-eventactivityidcontrol)`.
#[cfg(not(all(target_os = "windows", feature = "windows_drivers")))]
#[inline(always)]
pub fn with_activity<F: FnOnce() -> R, R>(f: F) -> R {
    #[cfg(target_os = "windows")]
    {
        let mut previous_activity_id: GUID = Default::default();

        let mut restore = RestoreActivityHolder {
            previous_activity_id: None,
        };

        unsafe {
            let result = EventActivityIdControl(
                EVENT_ACTIVITY_CTRL_CREATE_SET_ID,
                &mut previous_activity_id as *mut _ as *mut windows_sys::core::GUID,
            );
            if result == ERROR_SUCCESS {
                restore.previous_activity_id = Some(previous_activity_id);
            } else {
                // Failed to create/replace the activity ID. There is not much we can do about this.
            }
        }

        let result = f();
        // RestoreActivityHolder::drop() will run, even if f() panics, and will restore the
        // activity ID of the current thread.
        drop(restore);
        result
    }

    #[cfg(not(target_os = "windows"))]
    {
        f()
    }
}

#[cfg(not(all(target_os = "windows", feature = "windows_drivers")))]
struct RestoreActivityHolder {
    previous_activity_id: Option<GUID>,
}

#[cfg(not(all(target_os = "windows", feature = "windows_drivers")))]
impl Drop for RestoreActivityHolder {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                if let Some(previous_activity_id) = self.previous_activity_id.as_ref() {
                    EventActivityIdControl(
                        EVENT_ACTIVITY_CTRL_SET_ID,
                        previous_activity_id as *const GUID as *const windows_sys::core::GUID
                            as *mut _,
                    );
                }
            }
        }
    }
}
