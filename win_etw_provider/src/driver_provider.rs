//! An ETW provider for Windows kernel-mode drivers, built on the `Etw*` kernel routines from
//! `wdk-sys`. It mirrors the user-mode provider in `provider.rs`.

use crate::guid::GUID;
use crate::{Error, EventDataDescriptor, EventDescriptor, Provider};
use alloc::boxed::Box;
use core::convert::TryFrom;
use core::pin::Pin;
use core::ptr::null;
use core::sync::atomic::{AtomicU8, Ordering::SeqCst};
use wdk_sys::ntddk::{
    EtwActivityIdControl, EtwProviderEnabled, EtwRegister, EtwUnregister, EtwWriteEx,
    MmGetSystemRoutineAddress,
};
use wdk_sys::{
    EVENT_ACTIVITY_CTRL_CREATE_ID, EVENT_ACTIVITY_CTRL_CREATE_SET_ID, EVENT_ACTIVITY_CTRL_GET_ID,
    EVENT_ACTIVITY_CTRL_SET_ID, EVENT_DATA_DESCRIPTOR, EVENT_DESCRIPTOR, EVENT_FILTER_DESCRIPTOR,
    NTSTATUS, NT_SUCCESS, PVOID, REGHANDLE, UNICODE_STRING,
};
use widestring::{u16str, U16Str};
use windows_sys::Win32::System::Diagnostics::Etw::{
    EVENT_CONTROL_CODE_DISABLE_PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
};

type EtwSetInformationFn =
    unsafe extern "C" fn(REGHANDLE, wdk_sys::_EVENT_INFO_CLASS::Type, PVOID, u32) -> NTSTATUS;

/// Looks up `EtwSetInformation`, which kernels before Windows 10 do not export. Importing it
/// statically would prevent a driver that uses this crate from loading on those kernels.
///
/// Must be called at `PASSIVE_LEVEL`.
fn etw_set_information() -> Option<EtwSetInformationFn> {
    const NAME: &U16Str = u16str!("EtwSetInformation");
    let mut name = UNICODE_STRING {
        Length: (NAME.len() * 2) as u16,
        MaximumLength: (NAME.len() * 2) as u16,
        Buffer: NAME.as_ptr() as *mut u16,
    };
    // MmGetSystemRoutineAddress does not write through `Buffer`.
    let routine = unsafe { MmGetSystemRoutineAddress(&mut name) };
    if routine.is_null() {
        None
    } else {
        // SAFETY: the exported `EtwSetInformation` routine has this signature.
        Some(unsafe { core::mem::transmute::<PVOID, EtwSetInformationFn>(routine) })
    }
}

fn status_to_result(status: NTSTATUS) -> Result<(), Error> {
    if NT_SUCCESS(status) {
        Ok(())
    } else {
        Err(Error::WindowsError(status as u32))
    }
}

/// Generates a new activity ID.
pub fn new_activity_id() -> Result<GUID, Error> {
    let mut guid: wdk_sys::GUID = unsafe { core::mem::zeroed() };
    status_to_result(unsafe { EtwActivityIdControl(EVENT_ACTIVITY_CTRL_CREATE_ID, &mut guid) })?;
    Ok(guid.into())
}

/// Gets the current activity ID.
pub fn get_current_thread_activity_id() -> Result<GUID, Error> {
    let mut guid: wdk_sys::GUID = unsafe { core::mem::zeroed() };
    status_to_result(unsafe { EtwActivityIdControl(EVENT_ACTIVITY_CTRL_GET_ID, &mut guid) })?;
    Ok(guid.into())
}

/// Implements `Provider` by registering with ETW from a kernel-mode driver.
pub struct EtwDriverProvider {
    handle: REGHANDLE,

    // ETW holds a pointer to this until `EtwUnregister` returns.
    stable: Pin<Box<StableProviderData>>,
}

/// This data is stored in a Box, so that it has a stable address.
/// It is used to coordinate with ETW; ETW runs callbacks that need a stable pointer.
/// See `EtwRegister` and the "enable callback".
struct StableProviderData {
    max_level: AtomicU8,
}

/// See [ETWENABLECALLBACK](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nc-wdm-etwenablecallback).
unsafe extern "C" fn enable_callback(
    _source_id: *const wdk_sys::GUID,
    control_code: u32,
    level: u8,
    _match_any_keyword: u64,
    _match_all_keyword: u64,
    _filter_data: *mut EVENT_FILTER_DESCRIPTOR,
    context: PVOID,
) {
    // This should never happen.
    if context.is_null() {
        return;
    }
    let stable_data: &StableProviderData = &*(context as *const StableProviderData);
    match control_code {
        EVENT_CONTROL_CODE_ENABLE_PROVIDER | EVENT_CONTROL_CODE_DISABLE_PROVIDER => {
            stable_data.max_level.store(level, SeqCst);
        }
        // EVENT_CONTROL_CODE_CAPTURE_STATE asks the provider to log its state, which is not
        // exposed to Rust code. Other control codes are not recognized.
        _ => {}
    }
}

impl Provider for EtwDriverProvider {
    #[inline(always)]
    fn write(
        &self,
        options: Option<&crate::EventOptions>,
        descriptor: &EventDescriptor,
        data: &[EventDataDescriptor<'_>],
    ) {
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
                activity_id_ptr = id as *const GUID as *const wdk_sys::GUID;
            }
            if let Some(id) = options.related_activity_id.as_ref() {
                related_activity_id_ptr = id as *const GUID as *const wdk_sys::GUID;
            }
            if let Some(level) = options.level {
                event_descriptor.Level = level.0;
            }
        }

        // Failures are ignored, as in the user-mode provider: events may be dropped.
        let _ = unsafe {
            EtwWriteEx(
                self.handle,
                &event_descriptor,
                0, // filter
                0, // flags
                activity_id_ptr,
                related_activity_id_ptr,
                data.len() as u32,
                data.as_ptr() as *mut EVENT_DATA_DESCRIPTOR,
            )
        };
    }

    fn is_enabled(&self, level: u8, keyword: u64) -> bool {
        unsafe { EtwProviderEnabled(self.handle, level, keyword) != 0 }
    }

    fn is_event_enabled(&self, event_descriptor: &EventDescriptor) -> bool {
        let max_level = self.stable.as_ref().max_level.load(SeqCst);
        event_descriptor.level.0 <= max_level
    }
}

impl EtwDriverProvider {
    /// Registers an event provider with ETW.
    ///
    /// The implementation uses [EtwRegister](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-etwregister).
    pub fn new(provider_id: &GUID) -> Result<EtwDriverProvider, Error> {
        let mut stable = Box::into_pin(
            crate::try_box(StableProviderData {
                max_level: AtomicU8::new(0),
            })
            .ok_or(Error::AllocError)?,
        );
        let mut handle: REGHANDLE = 0;
        let stable_ptr: &mut StableProviderData = &mut stable;
        status_to_result(unsafe {
            EtwRegister(
                provider_id as *const GUID as *const wdk_sys::GUID,
                Some(enable_callback),
                stable_ptr as *mut StableProviderData as PVOID,
                &mut handle,
            )
        })?;
        Ok(EtwDriverProvider { handle, stable })
    }

    /// See TraceLoggingRegisterEx in traceloggingprovider.h.
    /// This registers provider metadata.
    pub fn register_provider_metadata(&mut self, provider_metadata: &[u8]) -> Result<(), Error> {
        self.set_provider_traits(provider_metadata)
    }

    /// Registers provider traits for a provider.
    ///
    /// ETW providers should not call this function directly. It is automatically
    /// called by the provider code that is generated by `win_etw_macros`.
    ///
    /// See [Provider Traits](https://docs.microsoft.com/en-us/windows/win32/etw/provider-traits).
    ///
    /// On kernels that do not export `EtwSetInformation` (before Windows 10), this does nothing
    /// and returns `Ok(())`: the provider still writes events, but without its traits (such as
    /// its name and provider group).
    pub fn set_provider_traits(&mut self, provider_traits: &[u8]) -> Result<(), Error> {
        let Some(etw_set_information) = etw_set_information() else {
            return Ok(());
        };
        status_to_result(unsafe {
            etw_set_information(
                self.handle,
                wdk_sys::_EVENT_INFO_CLASS::EventProviderSetTraits,
                provider_traits.as_ptr() as PVOID,
                u32::try_from(provider_traits.len()).unwrap(),
            )
        })
    }
}

impl Drop for EtwDriverProvider {
    fn drop(&mut self) {
        // Nothing can be done if this fails.
        let _ = unsafe { EtwUnregister(self.handle) };
    }
}

unsafe impl Send for EtwDriverProvider {}
unsafe impl Sync for EtwDriverProvider {}

/// Allows a driver to enter a nested activity scope. This creates a new activity ID,
/// sets this activity ID as the current activity ID of the current thread, and then runs the
/// provided function. After the function finishes, it restores the activity ID of the calling
/// thread.
///
/// See [EtwActivityIdControl](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-etwactivityidcontrol).
#[inline(always)]
pub fn with_activity<F: FnOnce() -> R, R>(f: F) -> R {
    let mut previous_activity_id: wdk_sys::GUID = unsafe { core::mem::zeroed() };
    let restore = RestoreActivityHolder {
        previous_activity_id: NT_SUCCESS(unsafe {
            EtwActivityIdControl(EVENT_ACTIVITY_CTRL_CREATE_SET_ID, &mut previous_activity_id)
        })
        .then_some(previous_activity_id),
    };
    let result = f();
    drop(restore);
    result
}

struct RestoreActivityHolder {
    previous_activity_id: Option<wdk_sys::GUID>,
}

impl Drop for RestoreActivityHolder {
    fn drop(&mut self) {
        if let Some(previous_activity_id) = self.previous_activity_id.as_mut() {
            let _ =
                unsafe { EtwActivityIdControl(EVENT_ACTIVITY_CTRL_SET_ID, previous_activity_id) };
        }
    }
}
