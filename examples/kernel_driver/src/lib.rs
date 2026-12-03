//! An event provider for a Windows kernel-mode driver.
//!
//! The provider is declared exactly as in user mode. Because `win_etw_provider` is built with the
//! `windows_drivers` feature, the generated code registers it with the kernel-mode ETW routines.

#![no_std]

use win_etw_macros::trace_logging_provider;

#[trace_logging_provider(name = "Example.KernelDriver")]
pub trait DriverEvents {
    fn process_created(pid: u64, image_name: &str);
}

/// Registers the provider and writes one event. A driver would typically register the provider
/// once, in `DriverEntry`, and keep it until `DriverUnload`.
pub fn report_process_created(pid: u64, image_name: &str) -> Result<(), win_etw_provider::Error> {
    let events = DriverEvents::new_err()?;
    events.process_created(None, pid, image_name);
    Ok(())
}
